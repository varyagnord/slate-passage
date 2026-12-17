import Konva from 'konva/lib/Core.js';
import { Image as CanvasImage } from 'konva/lib/shapes/Image.js';
import { Arrow } from 'konva/lib/shapes/Arrow.js';
import { Rect } from 'konva/lib/shapes/Rect.js';

const MAX_PIXELS = 12_000_000;
const STROKE = ['#1D4ED8', '#B91C1C', '#FFFFFF'];
const TOOL_NAMES = { arrow: 'Стрелка', rectangle: 'Рамка', crop:'Обрезать', highlight:'Выделить', hide:'Скрыть' };

async function isAnimated(file) {
  const header = new Uint8Array(await file.slice(0, 256).arrayBuffer());
  const text = String.fromCharCode(...header);
  if (text.startsWith('GIF')) {
    if (!window.ImageDecoder) return true;
    const decoder = new ImageDecoder({ type: 'image/gif', data: file.stream() });
    try {
      await decoder.completed;
      return decoder.tracks.selectedTrack.frameCount > 1;
    } catch { return true; }
    finally { decoder.close(); }
  }
  if (text.startsWith('RIFF') && text.slice(8, 12) === 'WEBP') return text.slice(12, 16) === 'VP8X' && !!(header[20] & 2);
  if (text.slice(4, 8) === 'ftyp') return text.includes('avis');
  if (text.slice(1, 4) !== 'PNG') return false;
  const bytes = new DataView(await file.arrayBuffer());
  for (let offset = 8; offset + 8 < bytes.byteLength;) {
    const length = bytes.getUint32(offset);
    const type = bytes.getUint32(offset + 4);
    if (type === 0x6163544c) return true; // acTL
    if (type === 0x49444154) return false; // IDAT
    offset += length + 12;
  }
  return false;
}

function rotateMark({ a, b, ...rest }, height, clockwise) {
  const rotate = ([x, y]) => clockwise ? [height - y, x] : [y, height - x];
  return { ...rest, a: rotate(a), b: rotate(b) };
}

function addMark(layer, mark, width, height) {
  const [x, y] = mark.a;
  const [endX, endY] = mark.b;
  const strokeWidth = Math.max(3, Math.min(width, height) / 140);
  if (mark.tool === 'arrow') {
    layer.add(new Arrow({
      points: [x, y, endX, endY], fill: mark.color, stroke: mark.color, strokeWidth,
      pointerLength: strokeWidth * 4, pointerWidth: strokeWidth * 3, lineCap: 'round', lineJoin: 'round',
    }));
  } else {
    layer.add(new Rect({
      x: Math.min(x, endX), y: Math.min(y, endY), width: Math.abs(x - endX), height: Math.abs(y - endY),
      stroke:mark.tool==='rectangle'?mark.color:mark.tool==='crop'?'#1572fa':undefined,
      dash:mark.tool==='crop'?[10,6]:undefined,
      fill:mark.tool==='hide'?'#142239':mark.tool==='highlight'?'rgba(255,209,0,.4)':mark.tool==='crop'?'rgba(45,115,255,.15)':undefined,
      strokeWidth,cornerRadius:mark.tool==='rectangle'?strokeWidth/2:0,
    }));
  }
}

function jpegOrPng(file) {
  return ['image/jpeg', 'image/png', 'image/webp', 'image/bmp'].includes(file.type);
}

export async function editImage(file, withAlt, privateShot=false) {
  const dialog = document.createElement('dialog');
  dialog.className = 'image-edit-dialog';
  dialog.setAttribute('aria-label', 'Предпросмотр изображения');
  dialog.innerHTML = `
    <div class="image-edit-shell">
      <header class="flex flex-wrap items-center justify-between gap-2">
        <h2 class="text-xl font-semibold">Предпросмотр изображения</h2>
        <button type="button" class="admin-link" data-dismiss>Отменить</button>
      </header>
      <div class="image-edit-tools" role="group" aria-label="Инструменты разметки" hidden>
        <button type="button" class="admin-link" data-rotate="-1" aria-label="Повернуть влево">↶ 90°</button>
        <button type="button" class="admin-link" data-rotate="1" aria-label="Повернуть вправо">↷ 90°</button>
        <button type="button" class="admin-link" data-tool="arrow" aria-pressed="true">Стрелка</button>
        <button type="button" class="admin-link" data-tool="rectangle" aria-pressed="false">Рамка</button>
        <label class="sr-only" for="image-edit-color">Цвет разметки</label>
        <select id="image-edit-color" class="field-input image-edit-color">
          <option value="0">Синий</option><option value="1">Красный</option><option value="2">Белый</option>
        </select>
        <button type="button" class="admin-link" data-undo disabled>Отменить правку</button>
        <button type="button" class="admin-link" data-redo disabled>Повторить</button>
      </div>
      <div class="image-edit-stage" aria-label="Изображение и область разметки" tabindex="0"></div>
      <p class="text-sm text-(--muted)" role="status" data-editor-status>Готовим предпросмотр…</p>
      <form class="flex flex-wrap items-end gap-3">
        <label class="min-w-0 flex-1 text-sm" data-alt>Описание изображения<input class="field-input mt-2" name="alt" maxlength="160"></label>
        <button class="primary-button min-h-11" disabled>Вставить изображение</button>
      </form>
    </div>`;
  const tr=window.miroCards?.tr||((v)=>v);
  for(const key of ['highlight','hide','crop']){
    const b=document.createElement('button');b.type='button';b.dataset.tool=key;b.className='admin-link';b.setAttribute('aria-pressed','false');
    b.textContent=tr(TOOL_NAMES[key]);dialog.querySelector('label').before(b)
  }
  for(const n of dialog.querySelectorAll('h2,button'))n.textContent=tr(n.textContent);
  for(const n of dialog.querySelectorAll('[data-rotate]'))n.title=tr(n.getAttribute('aria-label'));
  if(privateShot)dialog.classList.add('dm-studio');
  const viewport = dialog.querySelector('.image-edit-stage');
  const status = dialog.querySelector('[data-editor-status]');
  const tools = dialog.querySelector('.image-edit-tools');
  const form = dialog.querySelector('form');
  if(privateShot)form.dataset.policy=tr('Скройте личные данные перед отправкой');
  const confirm = form.querySelector('button');
  const undoButton = dialog.querySelector('[data-undo]');
  const redoButton = dialog.querySelector('[data-redo]');
  dialog.querySelector('[data-alt]').hidden = !withAlt;
  confirm.textContent = withAlt||privateShot ? tr('Вставить изображение') : 'Загрузить изображение';
  const originalUrl = URL.createObjectURL(file);
  const image = new window.Image();
  image.alt = '';
  image.src = originalUrl;
  let stage;
  let drawing;
  let layer;
  let resize;
  let tool = 'arrow';
  let edit = { turn: 0, marks: [] };
  const undo = [];
  const redo = [];
  let result;
  let editable = false;
  let animated = true;
  const width = () => edit.turn % 2 ? image.naturalHeight : image.naturalWidth;
  const height = () => edit.turn % 2 ? image.naturalWidth : image.naturalHeight;

  const frame=()=>edit.crop||{x:0,y:0,w:width(),h:height()};
  function commit(mark){
    if(mark.tool!=='crop'){change({...edit,marks:[...edit.marks,mark]});return}
    const [x,y]=mark.a.map((v,i)=>Math.ceil(Math.min(v,mark.b[i])));
    const [w,h]=mark.a.map((v,i)=>Math.floor(Math.max(v,mark.b[i]))-[x,y][i]);
    if(w<8||h<8){paint();return}
    change({...edit,crop:{x,y,w,h}})
  }
  function paint() {
    if (!stage) return;
    const w = width();
    const h = height();
    const rect=frame();
    const scale = Math.min(1, viewport.clientWidth / rect.w, viewport.clientHeight / rect.h);
    if (!scale) return;
    stage.size({ width: Math.round(rect.w * scale), height: Math.round(rect.h * scale) });
    layer.offset({x:rect.x,y:rect.y});
    layer.scale({ x: scale, y: scale });
    layer.destroyChildren();
    layer.add(new CanvasImage({
      image, x: edit.turn === 1 || edit.turn === 2 ? w : 0,
      y: edit.turn === 2 || edit.turn === 3 ? h : 0, rotation: edit.turn * 90,
    }));
    for (const mark of drawing ? [...edit.marks, drawing] : edit.marks) addMark(layer, mark, w, h);
    layer.draw();
  }

  function history() {
    undoButton.disabled = !undo.length;
    redoButton.disabled = !redo.length;
    paint();
    status.textContent=frame().w+" × "+frame().h;
  }

  function change(next) {
    undo.push(edit);
    redo.length = 0;
    edit = next;
    history();
  }

  function position(event) {
    const bounds = stage.content.getBoundingClientRect();
    const scale = layer.scaleX();
    return [
      frame().x+Math.max(0, Math.min(frame().w, (event.clientX - bounds.left) / scale)),
      frame().y+Math.max(0, Math.min(frame().h, (event.clientY - bounds.top) / scale)),
    ];
  }

  const completion = new Promise(resolve => {
    dialog.addEventListener('close', () => {
      resize?.disconnect();
      stage?.destroy();
      URL.revokeObjectURL(originalUrl);
      dialog.remove();
      resolve(result);
    }, { once: true });
  });
  document.body.append(dialog);
  dialog.showModal();
  dialog.querySelector('[data-dismiss]').addEventListener('click', () => dialog.close());

  dialog.querySelectorAll('[data-rotate]').forEach(button => button.addEventListener('click', () => {
    const clockwise = button.dataset.rotate === '1';
    const {x,y,w,h}=frame();
    change({
      crop:edit.crop?{x:clockwise?height()-y-h:y,y:clockwise?x:width()-x-w,w:h,h:w}:null,
      turn: (edit.turn + (clockwise ? 1 : 3)) % 4,
      marks: edit.marks.map(mark => rotateMark(mark, clockwise ? height() : width(), clockwise)),
    });
  }));
  dialog.querySelectorAll('[data-tool]').forEach(button => button.addEventListener('click', () => {
    drawing=undefined;paint();tool = button.dataset.tool;
    dialog.querySelectorAll('[data-tool]').forEach(candidate => candidate.setAttribute('aria-pressed', String(candidate === button)));
    status.textContent = tr(TOOL_NAMES[tool])+' · '+tr('Проведите по изображению, чтобы выбрать область');
  }));
  undoButton.addEventListener('click', () => {
    redo.push(edit);
    edit = undo.pop();
    history();
  });
  redoButton.addEventListener('click', () => {
    undo.push(edit);
    edit = redo.pop();
    history();
  });

  viewport.addEventListener('pointerdown', event => {
    if (drawing?.pointer!==undefined|| !editable || event.button !== 0 || !event.target.closest('canvas')) return;
    event.preventDefault();
    viewport.setPointerCapture(event.pointerId);
    const start = position(event);
    drawing = {
      tool, a: start, b: start, pointer: event.pointerId,
      color: STROKE[Number(dialog.querySelector('select').value)],
    };
  });
  viewport.addEventListener('pointermove', event => {
    if (drawing?.pointer !== event.pointerId) return;
    drawing.b = position(event);
    paint();
  });
  viewport.addEventListener('pointerup', event => {
    if (drawing?.pointer !== event.pointerId) return;
    const mark = drawing;
    drawing = undefined;
    mark.b = position(event);
    if (Math.hypot(mark.b[0] - mark.a[0], mark.b[1] - mark.a[1]) > 4) {
      commit(mark);
    } else paint();
  });
  viewport.addEventListener('pointercancel', () => { drawing = undefined; paint(); });
  viewport.addEventListener('keydown', event => {
    if (!editable || (drawing && drawing.pointer !== undefined)) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      if (!drawing) {
        const rect=frame(),origin = [rect.x+rect.w / 3, rect.y+rect.h / 3];
        drawing = { tool, a: origin, b: [rect.x+rect.w * 2 / 3,rect.y+rect.h * 2 / 3],
          color: STROKE[Number(dialog.querySelector('select').value)] };
        status.textContent = 'Стрелки изменяют разметку. Enter добавляет её, Esc отменяет.';
        paint();
      } else {
        const mark = drawing;
        drawing = undefined;
        commit(mark);
        status.textContent = 'Разметка добавлена.';
      }
    } else if (drawing && event.key === 'Escape') {
      event.preventDefault();
      drawing = undefined;
      paint();
    } else if (drawing && event.key.startsWith('Arrow')) {
      event.preventDefault();
      const rect=frame(),step = event.shiftKey ? 20 : 5;
      const [x, y] = drawing.b;
      drawing.b = [
        Math.max(rect.x, Math.min(rect.x+rect.w, x + (event.key === 'ArrowRight' ? step : event.key === 'ArrowLeft' ? -step : 0))),
        Math.max(rect.y, Math.min(rect.y+rect.h, y + (event.key === 'ArrowDown' ? step : event.key === 'ArrowUp' ? -step : 0))),
      ];
      paint();
    }
  });

  form.addEventListener('submit', event => {
    event.preventDefault();
    confirm.disabled = true;
    const finish = editedFile => {
      if (!dialog.open) return;
      result = { file: editedFile, alt: form.elements.alt.value.trim(), encode: !animated };
      dialog.close();
    };
    if(privateShot&&!editable){status.textContent=tr('Неподходящий файл');return}
    if (!editable || (!edit.turn && !edit.marks.length&&!edit.crop)) return finish(file);
    drawing=undefined;paint();
    const scale = layer.scaleX();
    layer.scale({x:1,y:1});
    const canvas=layer.toCanvas({width:frame().w,height:frame().h,pixelRatio:1});
    layer.scale({x:scale,y:scale});
    canvas.toBlob(blob => {
      if (blob?.size && blob.size <= 20 * 1024 * 1024) {
        finish(new File([blob], file.name.replace(/\.[^.]*$/, '') + '.png', { type: 'image/png' }));
      } else {
        status.textContent = 'Готовое изображение превышает 20 МиБ. Сохраните изменения в меньшем файле или отмените правку.';
        confirm.disabled = false;
      }
    }, 'image/png');
  });

  try {
    const outcomes = await Promise.allSettled([image.decode(), isAnimated(file)]);
    if (!dialog.open) return completion;
    animated = outcomes[1].status !== 'fulfilled' || outcomes[1].value;
    if (outcomes[0].status === 'fulfilled') {
      editable = !animated && image.naturalWidth * image.naturalHeight <= MAX_PIXELS;
      if (editable) {
        tools.hidden = false;
        stage = new Konva.Stage({ container: viewport });
        layer = new Konva.Layer({ listening: false });
        stage.add(layer);
        resize = new ResizeObserver(paint);
        resize.observe(viewport);
        paint();
      } else viewport.append(image);
      status.textContent = image.naturalWidth + ' × ' + image.naturalHeight + (animated ? ' · анимация сохраняется' : '');
    } else {
      viewport.hidden = true;
      status.textContent = 'Браузер не открыл предпросмотр. Файл проверит сервер.';
    }
    confirm.disabled = false;
    if(privateShot&&!editable){confirm.disabled=true;status.textContent=tr('Неподходящий файл')}
    if (outcomes[0].status !== 'fulfilled') animated = animated || !jpegOrPng(file);
  } catch {
    viewport.hidden = true;
    status.textContent = 'Предпросмотр недоступен. Файл проверит сервер.';
    confirm.disabled = false;
  }
  return completion;
}
