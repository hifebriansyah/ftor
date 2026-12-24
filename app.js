'use strict';
const $ = selector => document.querySelector(selector);
const app = $('#app');
const query = $('#query');
const icons = {
  plus:'M12 5v14M5 12h14', check:'m5 12 4 4 10-10', left:'m15 6-6 6 6 6',
  right:'m9 6 6 6-6 6', down:'M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4',
  play:'M6 4v16l13-8Z', pause:'M6 4h4v16H6zm8 0h4v16h-4z', arrow:'M4 12h16m-6-6 6 6-6 6',
  captions:'M5 5h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM7 15h4m4 0h2M7 11h2m4 0h4',
  volume:'M11 5 6 9H2v6h4l5 4ZM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14', muted:'M11 5 6 9H2v6h4l5 4ZM22 9l-6 6M16 9l6 6',
  full:'M8 3H5a2 2 0 0 0-2 2v3M21 8V5a2 2 0 0 0-2-2h-3M3 16v3a2 2 0 0 0 2 2h3M16 21h3a2 2 0 0 0 2-2v-3',
  small:'M8 3v3a2 2 0 0 1-2 2H3M21 8h-3a2 2 0 0 1-2-2V3M3 16h3a2 2 0 0 1 2 2v3M16 21v-3a2 2 0 0 1 2-2h3',
  pip:'M21 9V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h4M14 13h6a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2h-6a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2Z',
  external:'M14 4h6v6m0-6L10 14m-1-9H4v15h15v-5',
  trash:'M3 6h18m-2 0v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6m3 0V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2m-6 5v6m4-6v6'
};
const icon = name => `<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${icons[name]}"/></svg>`;
const escapeHTML = value => String(value ?? '').replace(/[&<>"']/g,c=>(
  {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const dateLabel = day => new Date(day+'T12:00:00').toLocaleDateString('en-US',{month:'short',day:'numeric'});
const megabytes = bytes => (bytes/1048576).toFixed(1)+' MB';
const speedLabel = bytes => bytes>=1048576 ? megabytes(bytes)+'/s' : (bytes/1024).toFixed(0)+' KB/s';
const idle = job => ['Ready','Failed','Paused'].includes(job.state);
const imdb = id => 'https://www.imdb.com/title/'+id+'/';
const artwork = (id, type) => `https://images.metahub.space/${type}/${type==='poster'?'small':'medium'}/${id}/img`;
const saved = JSON.parse(localStorage.getItem('ftor.list') || '{}');
const movies = new Map();
let listings, slide=0, featured=[], revision=0, jobs=[], timer, toastTimer, todayOnly=false;

function toast(message) {
  clearTimeout(toastTimer);
  // An open player covers everything outside it.
  (document.fullscreenElement || (player.open?player:document.body)).append($('#toast'));
  $('#toast').textContent=message;
  toastTimer=setTimeout(()=>$('#toast').textContent='',3200);
}

async function api(path, body, method=body?'POST':'GET') {
  const response=await fetch('/api/'+path, method==='GET' ? {cache:'no-store'} : {
    method, headers:{'Content-Type':'application/json','X-FTor':'1'}, body:body && JSON.stringify(body)
  });
  if (!response.ok) throw new Error((await response.text()).slice(0,160) || 'Server unavailable.');
  if (method==='GET') return response.json();
}

async function details(id) {
  if (!movies.has(id)) movies.set(id,await api('movie/'+id));
  return movies.get(id);
}

function poster(m, badge='') {
  const fallback=artwork(m.id,'poster');
  return `<div class="cover"><div class="fallback">${escapeHTML(m.title)}</div>
    <img loading="lazy" alt="" src="${escapeHTML(m.poster || fallback)}" data-backup="${fallback}">
    ${badge}</div>`;
}

document.addEventListener('error',event=>{
  const img=event.target;
  if (!(img instanceof HTMLImageElement)) return;
  const backup=img.dataset.backup;
  if (backup && img.src!==backup) img.src=backup;
  else img.remove();
},true);

function cards(items) {
  return items.map(m=>{
    const now=m.date && m.date===listings?.today;
    const label=m.date ? `<span class="badge ${now?'now':''}">${now?'Today':dateLabel(m.date)}</span>` : '';
    const sub=m.genres?.split(' · ').slice(0,2).join(' · ') || m.year;
    return `<a class="card" href="#/movie/${m.id}">${poster(m,label)}
      <h3 title="${escapeHTML(m.title)}">${escapeHTML(m.title)}</h3><div class="sub">${escapeHTML(sub)}</div></a>`;
  }).join('');
}

function arrows(type) {
  return `<div class="arrows">
    <button class="circle" data-${type}="-1" aria-label="Previous movies">${icon('left')}</button>
    <button class="circle" data-${type}="1" aria-label="Next movies">${icon('right')}</button>
  </div>`;
}

function shelf(title,items,tabs='') {
  return `<section><div class="row"><h2>${title}</h2>${tabs}${items.length?arrows('scroll'):''}</div>
    ${items.length ? `<div class="rail">${cards(items)}</div>` : `<div class="empty">${
      listings.calendarUnavailable ? 'Release calendar unavailable.' : 'No releases scheduled for this period.'}</div>`}</section>`;
}

function releases() {
  const tabs=`<div class="tabs"><button data-period="today" class="${todayOnly?'on':''}">Today</button>
    <button data-period="week" class="${todayOnly?'':'on'}">This week</button></div>`;
  const films=listings.week.filter(m=>!todayOnly || m.date===listings.today);
  return shelf('New releases',films,tabs);
}

function updateArrows() {
  document.querySelectorAll('.rail').forEach(rail=>{
    const controls=rail.parentElement.querySelector('.arrows');
    controls.hidden=rail.scrollWidth<=rail.clientWidth+1;
    controls.style.display=controls.hidden?'none':'';
    controls.firstElementChild.disabled=rail.scrollLeft<1;
    controls.lastElementChild.disabled=rail.scrollLeft+rail.clientWidth>=rail.scrollWidth-1;
  });
}
document.addEventListener('scroll',e=>{if(e.target.classList?.contains('rail'))updateArrows()},true);
window.addEventListener('resize',updateArrows);

function saveLabel(id) {
  return saved[id] ? icon('check')+'In my list' : icon('plus')+'My list';
}

function saveButton(id) {
  return `<button data-save="${id}" class="button ${saved[id]?'saved':''}" aria-pressed="${!!saved[id]}">${saveLabel(id)}</button>`;
}

function metadata(m) {
  const genres=m.genres?.split(' · ').slice(0,3).join(' · ');
  return `<div class="meta">
    ${m.rating?`<span><b>IMDb</b> ${escapeHTML(m.rating)}</span>`:''}
    ${[m.year,m.certificate,m.runtime].filter(Boolean).map(v=>`<span>${escapeHTML(v)}</span>`).join('')}
    ${genres?`<span class="genre">${escapeHTML(genres)}</span>`:''}
    </div>`;
}

function feature() {
  const item=featured[slide];
  const hero=$('.hero');
  if(!item || !hero) return;
  const label=item.date===listings.today?'Opening today':item.date?'This week in cinemas':'Box office spotlight';
  hero.innerHTML=`<img class="backdrop" src="${artwork(item.id,'background')}" data-backup="${escapeHTML(item.poster)}" alt="">
    <div class="copy"><div class="tag">${label}</div>
    <h1>${escapeHTML(item.title)}</h1><div id="featureInfo">${metadata(item)}</div>
    <div class="actions"><a class="button primary" href="#/movie/${item.id}">View details ${icon('arrow')}</a>
    ${saveButton(item.id)}</div></div>
    <div id="viewer"><div class="dotbar">${featured.map((m,i)=>
      `<button data-slide="${i}" aria-label="${escapeHTML(m.title)}" class="${i===slide?'on':''}"></button>`).join('')}</div>
    ${arrows('step')}</div>`;
  const box=$('#featureInfo');
  details(item.id).then(m=>{
    if(box.isConnected) box.innerHTML=metadata(m)+`<p class="plot">${escapeHTML(m.plot)}</p>`;
  }).catch(()=>{});
}

function discover() {
  const {today,week,hits,soon,stale}=listings;
  featured=[...week.filter(m=>m.date===today),...hits.slice(0,4)].slice(0,5);
  if(!featured.length) featured=soon.slice(0,4);
  if(slide>=featured.length) slide=0;
  app.innerHTML=`${featured.length?'<div class="hero"></div>':''}
    ${stale?'<p class="sub">Some listings could not refresh. Showing available data.</p>':''}
    <div id="releases">${releases()}</div>
    ${hits.length?shelf('Worldwide box office hits',hits):''}
    ${soon.length?shelf('Coming soon',soon):''}
    <footer><a class="text-link" href="https://www.boxofficemojo.com/calendar/" target="_blank" rel="noopener">US release calendar · Box Office Mojo by IMDbPro</a>
    <span>Film data from IMDb and Cinemeta</span></footer>`;
  feature();
  updateArrows();
}

function empty(message,action='Discover movies') {
  return `<div class="empty">${escapeHTML(message)}<a class="button" href="#/">${action}</a></div>`;
}

function moviePage(m) {
  const credits=[['Director',m.director],['Starring',m.cast]].filter(pair=>pair[1]);
  app.innerHTML=`<a class="back" href="#/" id="back">${icon('left')} Back</a>
    <article class="detail">
    <img class="backdrop" alt="" src="${artwork(m.id,'background')}">
    ${poster(m)}<div class="copy">
    <h1>${escapeHTML(m.title)}</h1>${metadata(m)}
    <p class="plot">${escapeHTML(m.plot)}</p>
    <div class="credits">${credits.map(([label,value])=>`<div><span>${label}</span>${escapeHTML(value)}</div>`).join('')}</div>
    <div class="actions">${saveButton(m.id)}<a class="button" target="_blank" rel="noopener" href="${imdb(m.id)}">IMDb ${icon('external')}</a></div></div>
    </article>
    <div class="downloads">
      <div><h3>Save to server</h3><div class="sub">MP4 with audio. Availability varies by title.</div></div>
      <div class="actions"><select id="quality" aria-label="Video quality">
      ${[480,720,1080,1600].map(q=>`<option value="${q}" ${q===720?'selected':''}>${q}p</option>`).join('')}</select>
      <button class="button" data-start="${m.id}" data-sample="true">Sample</button>
      <button class="button primary" data-start="${m.id}">${icon('down')} Download</button>
      </div>
    </div><div id="jobs" data-id="${m.id}"></div>`;
  $('#back').onclick=e=>{if(history.state?.local){e.preventDefault();history.back()}};
  $('#quality').onchange=renderJobs;
  renderJobs();
}

function renderJobs() {
  const counter=jobs.filter(j=>!idle(j)).length;
  $('#active').textContent=counter || '';
  const box=$('#jobs');
  if(!box) return;
  const visible=jobs.filter(j=>!box.dataset.id || j.id===box.dataset.id);
  document.querySelectorAll('[data-start]').forEach(btn=>{
    const job=visible.find(j=>j.sample===!!btn.dataset.sample && j.quality===Number($('#quality').value));
    btn.disabled=!!job && job.state!=='Failed';
  });
  if(!visible.length){
    box.innerHTML=box.dataset.id?'':empty('Your server has no downloads yet.');
    return;
  }
  box.innerHTML=visible.map(j=>{
    const ready=j.state==='Ready', failed=j.state==='Failed', paused=j.state==='Paused';
    return `<div class="job">
      <a href="#/movie/${j.id}">${poster(j)}</a>
      <div class="info"><a class="text-link" href="#/movie/${j.id}"><h3>${escapeHTML(j.title)}</h3></a>
        <div class="sub">${j.quality}p · ${j.sample?'sample':'MP4'} ·
        <span class="${ready?'ready':failed?'error':''}">${j.state}</span>
        ${ready?' · '+megabytes(j.bytes):paused || j.state==='Downloading'?
          [j.percent && j.percent+'%',j.bytes && megabytes(j.bytes),j.speed && speedLabel(j.speed)].filter(Boolean).join(' · '):''}</div>
        ${failed?`<div class="sub error">${escapeHTML(j.error)}</div>`:''}
        ${!ready && !failed?`<progress max="100" value="${j.percent}"></progress>`:''}
      </div><div class="actions">
        ${ready || playsEarly(j)?`<button class="button primary" data-play="${j.file}">${icon('play')} Play</button>`:
          ''}
        ${failed || paused?`<button class="button" data-retry="${j.file}">${paused?icon('down')+' Resume':'Retry'}</button>`:''}
        ${['Queued','Preparing','Downloading'].includes(j.state)?
          `<button class="button" data-pause="${j.file}">${icon('pause')} Pause</button>`:''}
        ${idle(j)?`<button class="button square" data-remove="${j.file}" title="Delete"
          aria-label="Delete ${escapeHTML(j.title)} ${j.quality}p${j.sample?' sample':''}">${icon('trash')}</button>`:''}
      </div></div>`;
  }).join('');
}

async function refreshJobs() {
  clearTimeout(timer);
  try {
    jobs=await api('downloads');
    renderJobs();
    followDownload();
  } catch {
    if($('#jobs')) $('#jobs').textContent='Unable to reach the server. Retrying…';
  } finally {
    timer=setTimeout(refreshJobs,jobs.some(j=>!idle(j))?2200:15000);
  }
}

async function enqueue({id,quality,sample,state}) {
  await api('download',{id,quality,sample});
  toast(state==='Paused'?'Resuming download':'Added to downloads');
  await refreshJobs();
}

async function pauseJob(file) {
  await api(`download/${file}/pause`,{});
  toast('Download paused');
  await refreshJobs();
}

async function removeJob(file) {
  const {title,quality,sample,bytes}=jobs.find(j=>j.file===file);
  const size=bytes?', '+megabytes(bytes):'';
  if(!confirm(`Delete “${title}” (${quality}p${sample?' sample':''}${size}) from the server? This cannot be undone.`)) return;
  await api('download/'+file,undefined,'DELETE');
  localStorage.removeItem('ftor.time.'+file);
  toast('Deleted from the server');
  await refreshJobs();
}

const player=$('#player'), video=$('video');
// Finished segments can be watched, whether or not more are coming.
const playsEarly = job => job.state!=='Ready' && job.percent>0;
let playing, hls;  // playing: {file, live}, live while watching an unfinished download

function loadHls() {
  return window.Hls ? Promise.resolve() : new Promise((resolve,reject)=>{
    const script=document.createElement('script');
    script.src='/hls.js';
    script.onload=resolve;
    script.onerror=()=>reject(new Error('Unable to load the player.'));
    document.head.append(script);
  });
}

// The player has its own bar, because browsers take no extra buttons in theirs.
const controls=$('#screen'), control=name=>$(`[data-control=${name}]`);
const clock = s => {
  s=Math.floor(s) || 0;
  const pad=n=>String(n).padStart(2,'0');
  return (s>=3600?Math.floor(s/3600)+':'+pad(Math.floor(s/60)%60):Math.floor(s/60))+':'+pad(s%60);
};
let idleTimer;

function setControl(name,symbol,label) {
  control(name).innerHTML=icon(symbol);
  if(label) control(name).title=control(name).ariaLabel=label;
}

function wake() {
  clearTimeout(idleTimer);
  controls.classList.remove('idle');
  idleTimer=setTimeout(()=>{
    if(!video.paused && menu.hidden) controls.classList.add('idle');
  },2600);
}

function showTime() {
  const {currentTime,duration}=video, known=Number.isFinite(duration);
  $('#seek').value=known?currentTime/duration*1000:0;
  $('#seek').style.setProperty('--at',$('#seek').value/10+'%');
  $('#seek').ariaValueText=clock(currentTime);
  $('#time').textContent=`${clock(currentTime)} / ${clock(known?duration:0)}`;
}

function showVolume() {
  const silent=video.muted || !video.volume;
  setControl('mute',silent?'muted':'volume',silent?'Unmute (M)':'Mute (M)');
  $('#volume').value=silent?0:video.volume;
  $('#volume').style.setProperty('--at',$('#volume').value*100+'%');
}

function showPlaying() {
  setControl('play',video.paused?'play':'pause',video.paused?'Play (Space)':'Pause (Space)');
  wake();
}

function showFull() {
  const full=!!document.fullscreenElement;
  setControl('full',full?'small':'full',full?'Exit full screen (F)':'Full screen (F)');
}

const actions={
  play:()=>video.paused?video.play().catch(()=>{}):video.pause(),
  mute:()=>{video.muted=!video.muted},
  rate:()=>{
    const rates=[1,1.25,1.5,2,.75];
    video.defaultPlaybackRate=video.playbackRate=rates[(rates.indexOf(video.playbackRate)+1)%rates.length];
  },
  subtitles:()=>openMenu(menu.hidden),
  pip:()=>document.pictureInPictureElement?document.exitPictureInPicture():video.requestPictureInPicture().catch(()=>{}),
  full:()=>{
    if(document.fullscreenElement) document.exitFullscreen();
    else if(controls.requestFullscreen) controls.requestFullscreen().catch(()=>{});
    else video.webkitEnterFullscreen?.();  // iPhone: only the video itself
  }
};

$('#controls').onclick=e=>actions[e.target.closest('button')?.dataset.control]?.();
$('#seek').oninput=e=>{if(Number.isFinite(video.duration)) video.currentTime=e.target.value/1000*video.duration};
$('#volume').oninput=e=>{video.muted=false; video.volume=e.target.value};
for(const type of ['timeupdate','durationchange','seeking','emptied']) video.addEventListener(type,showTime);
for(const type of ['play','pause','emptied']) video.addEventListener(type,showPlaying);
video.onvolumechange=showVolume;
video.onratechange=()=>{control('rate').textContent=video.playbackRate+'×'};
video.onclick=e=>{
  if(!menu.hidden) openMenu(false);
  else if(e.pointerType!=='touch') actions.play();
};
video.ondblclick=e=>{if(e.pointerType!=='touch') actions.full()};
controls.onpointermove=controls.onpointerdown=controls.onfocusin=wake;
document.addEventListener('fullscreenchange',showFull);
window.addEventListener('keydown',e=>{
  if(!player.open || e.metaKey || e.ctrlKey || e.altKey || e.target.matches('select')) return;
  const key=e.key.toLowerCase(), step={arrowleft:-5,arrowright:5}[key];
  if(key===' ' && e.target.closest('button')) return;
  if(step && e.target.type!=='range') video.currentTime+=step;
  else if(key===' ' || key==='k') actions.play();
  else if(key==='f') actions.full();
  else if(key==='m') actions.mute();
  else if(key==='c' && subtitle?.track) showSubtitles(!subtitlesOn());
  else return;
  e.preventDefault();
  wake();
});

// Subtitles belong to a movie, so every quality and device shares the file. The
// timing and whether they are shown are remembered per browser.
const menu=$('#subtitles');
let subtitle;  // {id, track, source, name, found}, track is missing without subtitles
const offsetKey = id => 'ftor.subtitle-offset.'+id;
const offset = () => Number(localStorage.getItem(offsetKey(subtitle.id))) || 0;
const subtitlesOn = () => subtitle?.track?.track.mode==='showing';
const languageNames = new Intl.DisplayNames('en',{type:'language'});
const languageName = code => ({pob:'Portuguese (Brazil)',spl:'Spanish (Latin America)',zht:'Chinese (traditional)',
  zhc:'Chinese (Cantonese)',zhe:'Chinese (bilingual)'})[code] || languageNames.of(code);

/** Decode a subtitle file and turn SubRip into WebVTT, the only format browsers show. */
function toVtt(buffer,id,name) {
  const bytes=new Uint8Array(buffer);
  let text;
  if(bytes[0]===0xff && bytes[1]===0xfe) text=new TextDecoder('utf-16le').decode(bytes);
  else if(bytes[0]===0xfe && bytes[1]===0xff) text=new TextDecoder('utf-16be').decode(bytes);
  else try {text=new TextDecoder('utf-8',{fatal:true}).decode(bytes)}
  catch {text=new TextDecoder('windows-1252').decode(bytes)}
  text=text.replace(/\r\n?/g,'\n');
  // The first line may carry text: it tells every device which subtitles these are.
  const heading=`WEBVTT ${id} ${name.replace(/\s+|-->/g,' ')}`;
  if(text.startsWith('WEBVTT')) text=text.replace(/^.*/,()=>heading);
  else {
    const time=(h,m,s,ms)=>`${h.padStart(2,'0')}:${m}:${s}.${ms.padEnd(3,'0')}`;
    text=heading+'\n\n'+text.trim()
      .replace(/^\s*(\d+):(\d\d):(\d\d)[,.](\d{1,3})\s*-->\s*(\d+):(\d\d):(\d\d)[,.](\d{1,3}).*$/gm,
        (_,...t)=>time(...t.slice(0,4))+' --> '+time(...t.slice(4,8)))
      .replace(/\{\\[^}]*\}|<(?!\/?[ibu]>)[^>\n]*>/gi,'')+'\n';
  }
  if(!/^(\d+:)?\d\d:\d\d\.\d{3}\s+-->/m.test(text)) throw new Error('This is not an SRT or VTT subtitle file.');
  return text;
}

function shiftCues() {
  const by=offset();
  for(const cue of subtitle.track.track.cues || []) {
    cue.base??=[cue.startTime,cue.endTime];
    // Shift from the original times, so cues cut off at the start come back.
    [cue.startTime,cue.endTime]=cue.base.map(t=>Math.max(0,t+by));
  }
}

function renderSubtitles() {
  const track=!!subtitle?.track, on=subtitlesOn(), by=track?offset():0;
  control('subtitles').classList.toggle('on',on);
  const toggle=$('[data-sub=toggle]');
  toggle.hidden=$('#timing').hidden=$('[data-sub=remove]').hidden=!track;
  toggle.textContent=on?'On':'Off';
  toggle.ariaPressed=on;
  toggle.title='Show or hide subtitles (C)';
  $('#timing output').textContent=(by>0?'+':'')+by.toFixed(1)+' s';
}

/** The subtitles found on OpenSubtitles, in the chosen language. */
function renderFound() {
  const {found,source}=subtitle, select=$('#language');
  select.hidden=!found?.length;
  if(!found?.length) {
    $('#found').textContent=found ? 'No subtitles found on OpenSubtitles.' : 'Searching OpenSubtitles…';
    return;
  }
  const codes=[...new Set(found.map(s=>s.lang))].sort((a,b)=>languageName(a).localeCompare(languageName(b)));
  const wanted=localStorage.getItem('ftor.language') || 'eng';
  const lang=codes.includes(wanted) ? wanted : codes.includes('eng') ? 'eng' : codes[0];
  select.innerHTML=codes.map(c=>`<option value="${escapeHTML(c)}" ${c===lang?'selected':''}>${escapeHTML(languageName(c))}</option>`).join('');
  $('#found').innerHTML=found.filter(s=>s.lang===lang).map(s=>
    `<button data-found="${escapeHTML(s.id)}" class="${s.id===source?'on':''}">${escapeHTML(s.name)}</button>`).join('');
}

async function searchSubtitles() {
  const mine=subtitle;
  if(mine.found) return;
  renderFound();
  try {
    const response=await fetch(`https://opensubtitles-v3.strem.io/subtitles/movie/${mine.id}.json`,{signal:AbortSignal.timeout(20000)});
    if(!response.ok) throw new Error();
    mine.found=(await response.json()).subtitles.map(({id,lang,url,subtitleFileName,movieReleaseName})=>
      ({id:String(id),lang,url,name:(subtitleFileName || movieReleaseName || 'Subtitles '+id).replace(/\.(srt|vtt)$/i,'')}));
    if(subtitle===mine) renderFound();
  } catch {
    if(subtitle===mine) $('#found').textContent='Unable to reach OpenSubtitles. Open this menu again to retry.';
  }
}

function openMenu(show) {
  menu.hidden=!show;
  control('subtitles').ariaExpanded=show;
  wake();
  if(show && subtitle) searchSubtitles();
}

function showSubtitles(on) {
  subtitle.track.track.mode=on?'showing':'disabled';
}

function dropTrack() {
  if(!subtitle?.track) return;
  URL.revokeObjectURL(subtitle.track.src);
  subtitle.track.remove();
  subtitle.track=subtitle.source=undefined;
}

function setSubtitles(vtt) {
  dropTrack();
  if(vtt) {
    const track=document.createElement('track');
    track.kind='subtitles';
    track.label='Subtitles';
    track.src=URL.createObjectURL(new Blob([vtt],{type:'text/vtt'}));
    track.onload=shiftCues;
    subtitle.track=track;
    subtitle.source=vtt.match(/^WEBVTT (\S+)/)?.[1];
    video.append(track);
    showSubtitles(localStorage.getItem('ftor.subtitles')!=='off');
  }
  renderSubtitles();
  if(subtitle.found) renderFound();
}

async function loadSubtitles(id) {
  const mine=subtitle={id};
  renderSubtitles();
  const response=await fetch('/api/subtitles/'+id,{cache:'no-store'}).catch(()=>null);
  const vtt=response?.ok ? await response.text() : '';
  if(subtitle===mine && !mine.track) setSubtitles(vtt);
}

async function saveSubtitles(mine,buffer,source,name) {
  if(buffer.byteLength>1048576) throw new Error('This subtitle file is larger than 1 MB.');
  const vtt=toVtt(buffer,source,name);
  await api('subtitles/'+mine.id,vtt,'PUT');
  localStorage.removeItem(offsetKey(mine.id));
  localStorage.setItem('ftor.subtitles','on');
  if(subtitle===mine) setSubtitles(vtt);
}

async function pickSubtitles(id) {
  const mine=subtitle, {url,name}=mine.found.find(s=>s.id===id);
  const response=await fetch(url,{signal:AbortSignal.timeout(20000)}).catch(()=>null);
  if(!response?.ok) throw new Error('Unable to get these subtitles. Try another one.');
  await saveSubtitles(mine,await response.arrayBuffer(),id,name);
}

// Also fires for the subtitle menu of an iPhone's full-screen player.
video.textTracks.onchange=()=>{
  if(!subtitle?.track) return;
  localStorage.setItem('ftor.subtitles',subtitlesOn()?'on':'off');
  if(subtitlesOn()) shiftCues();
  renderSubtitles();
};

$('#language').onchange=e=>{
  localStorage.setItem('ftor.language',e.target.value);
  renderFound();
  $('#found').scrollTop=0;
};

menu.onclick=async e=>{
  const button=e.target.closest('button'), action=button?.dataset.sub, mine=subtitle;
  if(!button) return;
  try {
    if(button.dataset.found) {
      button.disabled=true;
      await pickSubtitles(button.dataset.found);
    } else if(action==='file') $('#subtitle-file').click();
    else if(action==='toggle') showSubtitles(!subtitlesOn());
    else if(action==='remove') {
      if(!confirm('Remove the subtitles of this movie from the server?')) return;
      await api('subtitles/'+mine.id,undefined,'DELETE');
      localStorage.removeItem(offsetKey(mine.id));
      if(subtitle===mine) setSubtitles('');
    } else {
      localStorage.setItem(offsetKey(mine.id),offset()+Number(action));
      shiftCues();
      renderSubtitles();
    }
  } catch(err) {
    button.disabled=false;
    toast(err.message);
  }
};

$('#subtitle-file').onchange=async e=>{
  const [file]=e.target.files, mine=subtitle;
  if(!file || !mine) return;
  try {
    await saveSubtitles(mine,await file.arrayBuffer(),'file',file.name);
  } catch(err) {toast(err.message)}
  e.target.value='';
};

setControl('subtitles','captions');
setControl('pip','pip');
control('pip').hidden=!document.pictureInPictureEnabled;
showTime();
showVolume();
showPlaying();
showFull();

function detach() {
  hls?.destroy();
  hls=undefined;
  video.onloadedmetadata=video.ontimeupdate=video.onended=null;
  video.removeAttribute('src');
  video.load();
}

function playingLabel(job) {
  const progress={Failed:'Download stopped at',Paused:'Download paused at'}[job.state] || 'Downloading';
  $('#playing').textContent=[job.title,job.quality+'p',playing.live && `${progress} ${job.percent}%`].filter(Boolean).join(' · ');
}

function open(file,live,start,paused) {
  const key='ftor.time.'+file;
  detach();
  playing={file,live};
  video.onloadedmetadata=()=>{
    if(start>0 && start<video.duration-(live?0:3)) video.currentTime=start;
    video.ontimeupdate=()=>localStorage.setItem(key,Math.floor(video.currentTime));
  };
  video.onended=()=>{
    if(!playing.live) localStorage.removeItem(key);
  };
  const url=live?`/live/${file}/index.m3u8`:'/video/'+file;
  if(live && window.Hls?.isSupported()) {
    hls=new Hls({startPosition:0});
    hls.loadSource(url);
    hls.attachMedia(video);
  } else video.src=url;
  if(!paused) video.play().catch(()=>{});
}

async function play(file) {
  const job=jobs.find(j=>j.file===file), live=job.state!=='Ready';
  if(live) await loadHls();
  open(file,live,Number(localStorage.getItem('ftor.time.'+file)));
  playingLabel(job);
  loadSubtitles(job.id);
  wake();
  player.showModal();
}

// The partial file is gone once the MP4 is complete, so continue from there.
function followDownload() {
  const job=playing?.live && jobs.find(j=>j.file===playing.file);
  if(!job) return;
  if(job.state==='Ready') open(job.file,false,video.currentTime,video.paused && !video.ended);
  playingLabel(job);
}
$('#close').onclick=()=>player.close();
// Escape closes an open subtitle menu before the player.
player.oncancel=e=>{
  if(menu.hidden) return;
  e.preventDefault();
  openMenu(false);
};
player.onclose=()=>{
  if(document.fullscreenElement) document.exitFullscreen();
  openMenu(false);
  playing=undefined;
  dropTrack();
  subtitle=undefined;
  detach();
};

async function route() {
  const current=++revision;
  if(player.open) player.close();
  const [page,param]=location.hash ? location.hash.slice(2).split('/') : [''];
  let q='';
  if(page==='search'){
    try {q=decodeURIComponent(param || '')} catch {q=param}
  }
  query.value=q;
  window.scrollTo(0,0);
  document.querySelectorAll('nav a').forEach(a=>a.classList.toggle('on',a.hash==='#/'+page));
  document.title='FTor • Movies';
  app.innerHTML='<div class="loading">Loading movies…</div>';
  try {
    if(page==='movie' && /^tt[0-9]{7,10}$/.test(param)) {
      const m=await details(param);
      if(current!==revision) return;
      document.title=m.title+' • FTor';
      moviePage(m);
      refreshJobs();
    } else if(page==='list' || q) {
      const list=q?await api('search?q='+encodeURIComponent(q)):Object.values(saved).reverse();
      if(current!==revision) return;
      app.innerHTML=`<h1 class="heading">${q?'Results for “'+escapeHTML(q)+'”':'My list'}</h1>`+
        (list.length?`<div class="grid">${cards(list)}</div>`:
          empty(q?'No movies found. Try another title or IMDb ID.':'Save films from a movie page to see them here.'));
    } else if(page==='downloads') {
      app.innerHTML='<h1 class="heading">Downloads</h1><div id="jobs"></div>';
      renderJobs();
      refreshJobs();
    } else {
      if(!listings || Date.now()-listings.loaded>900000){
        listings=await api('home');
        listings.loaded=Date.now();
      }
      if(current===revision)discover();
    }
  } catch(e) {
    if(current===revision) app.innerHTML=`<div class="empty">${escapeHTML(e.message)}<button class="button" id="retry">Try again</button></div>`;
  }
}

app.addEventListener('click',async e=>{
  const b=e.target.closest('button');
  if(!b)return;
  const d=b.dataset;
  try {
    if(d.period){
      todayOnly=d.period==='today';
      $('#releases').innerHTML=releases();
      updateArrows();
    } else if(d.scroll) {
      const rail=b.closest('section').querySelector('.rail');
      rail.scrollBy({left:Number(d.scroll)*rail.clientWidth*.92,behavior:'smooth'});
    } else if(d.step || d.slide!==undefined) {
      slide=d.step?(slide+Number(d.step)+featured.length)%featured.length:Number(d.slide);
      feature();
    } else if(d.save) {
      if(saved[d.save]) delete saved[d.save];
      else saved[d.save]=movies.get(d.save) || featured.find(m=>m.id===d.save);
      localStorage.setItem('ftor.list',JSON.stringify(saved));
      b.innerHTML=saveLabel(d.save);
      b.classList.toggle('saved',!!saved[d.save]);
      b.setAttribute('aria-pressed',!!saved[d.save]);
      toast(saved[d.save]?'Saved to My list':'Removed from My list');
    } else if(d.start || d.retry) {
      b.disabled=true;
      await enqueue(d.retry?jobs.find(j=>j.file===d.retry):
        {id:d.start,quality:Number($('#quality').value),sample:!!d.sample});
    } else if(d.pause) {
      b.disabled=true;
      await pauseJob(d.pause);
    } else if(d.remove) {
      await removeJob(d.remove);
    } else if(d.play) await play(d.play);
    else if(b.id==='retry')route();
  } catch(err) {
    b.disabled=false;
    toast(err.message);
  }
});
$('#search').onsubmit=e=>{
  e.preventDefault();
  const q=query.value.trim();
  if(!q)return;
  query.blur();
  const next=/^tt\d{7,10}$/i.test(q)?'#/movie/'+q.toLowerCase():'#/search/'+encodeURIComponent(q);
  if(location.hash===next) route();
  else location.hash=next;
};
window.addEventListener('keydown',e=>{
  if(e.key==='/' && e.target!==query && !player.open){e.preventDefault();query.focus()}
});
window.addEventListener('hashchange',e=>{
  if(!e.oldURL.endsWith(location.hash) && history.state===null)history.replaceState({local:true},'');
  route();
});
route();
refreshJobs();
