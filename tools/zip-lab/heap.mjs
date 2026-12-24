// Only attach to the visible local fixture. Run after ?memory has finished.
const timeout = setTimeout(() => process.exit(1), 45000);
const pages = await (await fetch("http://127.0.0.1:18954/json/list")).json();
const page = pages.find((x) => x.url === "http://127.0.0.1:18953/?memory");
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0,
  callbacks = {};
function send(method, params = {}, sessionId) {
  return new Promise((resolve) => {
    callbacks[++id] = resolve;
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });
}
let session;
ws.onmessage = ({ data }) => {
  const msg = JSON.parse(data);
  if (msg.id) callbacks[msg.id]?.(msg.result || msg.error);
  if (
    msg.method === "Target.attachedToTarget" &&
    msg.params.targetInfo.url === "http://127.0.0.1:18953/worker.js"
  )
    session = msg.params.sessionId;
};
ws.onopen = async () => {
  const evaluate = async (expression) =>
    (
      await send("Runtime.evaluate", {
        expression,
        returnByValue: true,
        awaitPromise: true,
      })
    ).result.value;
  if (
    !(await evaluate(
      'location.origin==="http://127.0.0.1:18953"&&document.visibilityState==="visible"',
    ))
  )
    process.exit(2);
  await send("Target.setAutoAttach", {
    autoAttach: true,
    waitForDebuggerOnStart: false,
    flatten: true,
  });
  for (const mode of ["baseline", "chunk", "wasm"]) {
    session = null;
    await evaluate(
      `(async()=>{const blob=await(await fetch("/fixture")).blob();const w=window.heapWorker=new Worker("/worker.js",{type:"module"});for(let i=0;i<6;i++)await new Promise(r=>{w.onmessage=e=>{if(!e.data.initialized)r()};w.postMessage({mode:"${mode}",blob})});return true})()`,
    );
    if (!session) throw Error("missing worker");
    console.log(mode, await send("Runtime.getHeapUsage", {}, session));
    await send("HeapProfiler.collectGarbage", {}, session);
    console.log("retained", await send("Runtime.getHeapUsage", {}, session));
    await evaluate("heapWorker.terminate()");
  }
  clearTimeout(timeout);
  ws.close();
};
