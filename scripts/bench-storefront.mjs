import { createRequire } from 'node:module';

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const storefront = process.env.BENCH_MARKET || 'https://miropencart.ru';
const competitor = 'https://liveopencart.ru';
const runs = Number(process.env.BENCH_RUNS || 5);
const routes = process.env.BENCH_OWN_ONLY === '1' ? [
  ['market-home', storefront + '/'],
  ['market-module', storefront + '/module/tbank-acquiring'],
] : [
  ['market-home', storefront + '/'],
  ['market-module', storefront + '/module/tbank-acquiring'],
  ['live-home', competitor + '/'],
  ['live-module', competitor + '/opencart-moduli-shablony/moduli/oplata/t-bank-ekvayring-dlya-opencart-%E2%80%94-kartyi-sbp-t-pay-i-cheki-54-fz'],
];
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM || '/usr/bin/chromium-browser',
  args: ['--no-sandbox'],
});
const results = [];

async function sample(page, cdp, url, label, mode, run) {
  let requests = 0;
  let transferred = 0;
  function request({ request }) {
    if (/^https?:/.test(request.url)) requests++;
  }
  function finish({ encodedDataLength }) {
    transferred += encodedDataLength;
  }
  cdp.on('Network.requestWillBeSent', request);
  cdp.on('Network.loadingFinished', finish);
  try {
    const response = await page.goto(url, { waitUntil: 'commit', timeout: 15_000 });
    if (!response?.ok()) throw new Error(`${url} returned ${response?.status()}`);
    await page.waitForTimeout(3000);
    const metrics = await page.evaluate(() => {
      const entry = performance.getEntriesByType('navigation')[0];
      const lcp = window.benchMetrics.lcp;
      const asset = lcp?.url && performance.getEntriesByName(lcp.url).at(-1);
      return {
        protocol: entry.nextHopProtocol,
        ttfb: Math.round(entry.responseStart),
        lcp: lcp ? Math.round(lcp.startTime) : null,
        cls: Number(window.benchMetrics.cls.toFixed(3)),
        image: lcp?.url ? new URL(lcp.url).pathname.split('/').at(-1) : null,
        mediaStart: asset ? Math.round(asset.startTime) : null,
      };
    });
    if (metrics.lcp === null) throw new Error(`No LCP observed for ${url}`);
    const result = { label, mode, run, ...metrics, requests, bytes: transferred };
    results.push(result);
    console.log(JSON.stringify(result));
  } catch (error) {
    console.error(JSON.stringify({ label, mode, run, error: error.message.split('\n')[0] }));
    if (label.startsWith('market-')) process.exitCode = 1;
  } finally {
    cdp.off('Network.requestWillBeSent', request);
    cdp.off('Network.loadingFinished', finish);
  }
}

try {
  for (let run = 1; run <= runs; run++) {
    // Change the order every time so that transient network changes affect both sites.
    const order = run % 2 ? routes : [...routes].reverse();
    for (const [label, url] of order) {
      const useProxy = process.env.BENCH_PROXY &&
        (process.env.BENCH_PROXY_OWN_ONLY !== '1' || label.startsWith('market-'));
      const context = await browser.newContext({
        ...(useProxy ? { proxy: { server: process.env.BENCH_PROXY } } : {}),
        viewport: { width: 390, height: 844 },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        locale: 'ru-RU',
        extraHTTPHeaders: { DNT: '1' },
      });
      try {
        await context.addInitScript(() => {
          Object.defineProperty(navigator, 'doNotTrack', { get: () => '1' });
          const metrics = window.benchMetrics = { lcp: null, cls: 0 };
          new PerformanceObserver(list => {
            for (const entry of list.getEntries()) metrics.lcp = entry;
          }).observe({ type: 'largest-contentful-paint', buffered: true });
          new PerformanceObserver(list => {
            for (const entry of list.getEntries()) if (!entry.hadRecentInput) metrics.cls += entry.value;
          }).observe({ type: 'layout-shift', buffered: true });
        });
        const page = await context.newPage();
        const cdp = await context.newCDPSession(page);
        await cdp.send('Network.enable');
        await cdp.send('Network.emulateNetworkConditions', {
          offline: false, latency: 100, downloadThroughput: 1_600_000, uploadThroughput: 200_000,
        });
        await cdp.send('Emulation.setCPUThrottlingRate', { rate: 3 });
        await sample(page, cdp, url, label, 'cold', run);
        if (process.env.BENCH_COLD_ONLY !== '1') await sample(page, cdp, url, label, 'warm', run);
      } finally {
        await context.close();
      }
    }
  }
} finally {
  await browser.close();
}

function percentile(rows, field, percentile) {
  const values = rows.map(row => row[field]).sort((a, b) => a - b);
  return values[Math.ceil(values.length * percentile) - 1];
}
for (const label of new Set(results.map(row => row.label))) {
  for (const mode of new Set(results.map(row => row.mode))) {
    const rows = results.filter(row => row.label === label && row.mode === mode);
    if (!rows.length) continue;
    const summary = Object.fromEntries(['ttfb', 'lcp', 'cls', 'requests', 'bytes'].map(field => [
      field, { median: percentile(rows, field, 0.5), p75: percentile(rows, field, 0.75) },
    ]));
    console.log(JSON.stringify({ label, mode, samples: rows.length, summary }));
  }
}
