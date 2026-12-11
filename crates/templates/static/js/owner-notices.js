(() => {
  const panel = document.querySelector('#owner-bell');
  if (!panel) return;
  const sound = panel.querySelector('[data-sound]');
  const soundKey = 'owner-notification-audio';
  let audio, latest, tabTimer;
  function label() {
    sound.textContent = localStorage.getItem(soundKey) === 'on' ? 'Выключить звук' : 'Включить звук';
  }
  async function chime() {
    if (!audio || audio.state !== 'running') return;
    [660, 880].forEach((frequency, index) => {
      const t = audio.currentTime + index * 0.095;
      const oscillator = audio.createOscillator(), gain = audio.createGain();
      oscillator.frequency.value = frequency;
      gain.gain.setValueAtTime(0.001,t);
      gain.gain.exponentialRampToValueAtTime(0.045,t+0.012);
      gain.gain.exponentialRampToValueAtTime(0.001,t+0.17);
      oscillator.connect(gain).connect(audio.destination);
      oscillator.start(t); oscillator.stop(t+0.18);
    });
  }
  async function unlock(){
    if (!window.AudioContext) return;
    audio ||= new AudioContext();
    await audio.resume().catch(()=>{});
  }
  sound.addEventListener('click', async () => {
    const on = localStorage.getItem(soundKey) !== 'on';
    localStorage.setItem(soundKey,on?'on':'off'); label();
    if (on) { await unlock(); await chime(); }
  });
  document.addEventListener('pointerdown', () => {if(localStorage.getItem(soundKey)==='on') unlock();}, {once:true});
  async function refresh() {
    clearTimeout(tabTimer);
    try {
      const response = await fetch('/admin/payouts/notifications',{cache:'no-store',redirect:'error'});
      if (!response.ok) return;
      const {items, unread} = await response.json();
      panel.hidden = false;
      panel.querySelector('[data-count]').textContent = unread ? String(unread) : '';
      const list = panel.querySelector('[data-items]');
      list.replaceChildren();
      for (const item of items) {
        const li = document.createElement('li'), a = document.createElement('a');
        a.className = item.unread ? 'admin-link font-bold' : 'admin-link';
        a.href = item.target; a.textContent = item.title;
        a.onclick = () => {fetch('/admin/payouts/notifications/'+item.id+'/read',{method:'POST',keepalive:true});};
        li.append(a); list.append(li);
      }
      if (!items.length) list.textContent = 'Новых уведомлений пока нет.';
      const first=items[0]?.id || '';
      if (latest !== undefined && first && first !== latest && localStorage.getItem(soundKey)==='on' && audio?.state==='running') {
        const notify=()=>{if(localStorage.getItem('owner-last-chime')!==first){localStorage.setItem('owner-last-chime',first);chime();}};
        if (navigator.locks) await navigator.locks.request('owner-chime',notify); else if(document.hasFocus()) notify();
      }
      latest=first;
      if (location.hash.startsWith('#instruction-')) {
        const item=document.getElementById(location.hash.slice(1));
        if(item) {for(let el=item;el;el=el.parentElement) if(el.tagName==='DETAILS') el.open=true;}
      }
    } catch { /* Reconnect on the next poll. */ }
    tabTimer=setTimeout(refresh,document.hidden?60000:15000);
  }
  label(); refresh();
})();
