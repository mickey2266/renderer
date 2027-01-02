/* A 2D canvas for reading pictures and drawing pixels, which is all that apps here use one for. */
import { Blob, toBase64 } from './data';
import { document } from './document';
import { HTMLCanvasElement, type HTMLImageElement } from './elements';
import { DOMException } from './exceptions';
import { expose } from './host';
import { keptPicture, loadPicture } from './pictures';
import { queueTask, wake } from './tasks';
import { URL } from './url';

export class ImageData {
  readonly data: Uint8ClampedArray;
  readonly width: number;
  readonly height: number;
  readonly colorSpace = 'srgb';
  constructor(a: number | Uint8ClampedArray, b: number, c?: number) {
    this.width = typeof a === 'number' ? a : b;
    this.height = typeof a === 'number' ? b : (c ?? a.length / 4 / b);
    this.data = typeof a === 'number' ? new Uint8ClampedArray(a * b * 4) : a;
  }
}

const waiting = new Map<number, (size: { width: number; height: number } | null) => void>();
let lastId = 0;

expose({
  hostBitmap(id: number, width: number, height: number) {
    waiting.get(id)?.(width ? { width, height } : null);
    waiting.delete(id);
  },
});

/** Pixels the host holds, or a copy of a canvas's. */
export class ImageBitmap {
  constructor(
    public width: number,
    public height: number,
    public id: number,
    public pixels: ImageData | null
  ) {}
  close() {
    if (this.id) host.closeBitmap(this.id);
    this.id = this.width = this.height = 0;
    this.pixels = null;
  }
}

type Source = Blob | ImageData | HTMLCanvasElement | HTMLImageElement;

const copyOf = (pixels: ImageData) => new ImageBitmap(pixels.width, pixels.height, 0, new ImageData(pixels.data.slice(), pixels.width));

export async function createImageBitmap(source: Source): Promise<ImageBitmap> {
  if (source instanceof ImageData) return copyOf(source);
  if (source instanceof HTMLCanvasElement) return copyOf(pixelsOf(source));
  const kept = source instanceof Blob && source.picture;
  const picture = await (kept ? keptPicture(kept) : loadPicture(source instanceof Blob ? URL.createObjectURL(source) : source.src));
  const id = ++lastId;
  const size = picture && (await new Promise<{ width: number; height: number } | null>((resolve) => {
    waiting.set(id, resolve);
    host.openBitmap(id, picture.name);
  }));
  if (!size) throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
  return new ImageBitmap(size.width, size.height, id, null);
}

const canvases = new WeakMap<HTMLCanvasElement, ImageData>();
const drawn = new Set<HTMLCanvasElement>();

function noteDrawn(canvas: HTMLCanvasElement): void {
  if (canvas.number) drawn.add(canvas);
  else canvas.onCopy = () => drawn.add(canvas);
  wake();
}

/** A canvas's pixels, cleared when its size changes. */
function pixelsOf(canvas: HTMLCanvasElement): ImageData {
  const { width, height } = canvas;
  let pixels = canvases.get(canvas);
  if (pixels?.width !== width || pixels.height !== height) {
    pixels = new ImageData(width, height);
    canvases.set(canvas, pixels);
  }
  return pixels;
}

/** Gives the host what was drawn since the last frame. */
export function showCanvases(): void {
  for (const canvas of drawn) {
    drawn.delete(canvas);
    if (!canvas.number) continue;
    const { width, height, data } = pixelsOf(canvas);
    canvas.picture = host.showCanvas(canvas.number, width, height, data);
  }
}

/** Part of some pixels, clear where it lies outside them. */
function take(from: ImageData, x: number, y: number, width: number, height: number): ImageData {
  const to = new ImageData(width, height);
  put(to, from, -x, -y);
  return to;
}

function put(to: ImageData, from: ImageData, x: number, y: number): void {
  const left = Math.max(0, -x);
  const count = Math.min(from.width, to.width - x) - left;
  if (count <= 0) return;
  for (let row = Math.max(0, -y); row < Math.min(from.height, to.height - y); row++) {
    const start = (row * from.width + left) * 4;
    to.data.set(from.data.subarray(start, start + count * 4), ((y + row) * to.width + x + left) * 4);
  }
}

function blends(from: number, to: number, smooth: boolean): { first: number; weights: number[] }[] {
  const step = from / to;
  const reach = Math.max(1, step);
  return Array.from({ length: to }, (_, i) => {
    if (!smooth) return { first: Math.floor((i + 0.5) * step), weights: [1] };
    const centre = (i + 0.5) * step - 0.5;
    const first = Math.max(0, Math.floor(centre - reach) + 1);
    const last = Math.min(from - 1, Math.ceil(centre + reach) - 1);
    const weights = Array.from({ length: last - first + 1 }, (_, k) => reach - Math.abs(first + k - centre));
    const sum = weights.reduce((a, b) => a + b, 0);
    return { first, weights: weights.map((w) => w / sum) };
  });
}

/** Colours count by their opacity, so clear pixels don't darken the edges. */
function resize(from: ImageData, width: number, height: number, smooth: boolean): ImageData {
  if (width === from.width && height === from.height) return from;
  const across = blends(from.width, width, smooth);
  const rows = new Float32Array(width * from.height * 4);
  for (let y = 0, at = 0; y < from.height; y++)
    for (const { first, weights } of across) {
      let p = (y * from.width + first) * 4;
      for (const weight of weights) {
        const alpha = from.data[p + 3] * weight;
        if (alpha) for (let c = 0; c < 3; c++) rows[at + c] += from.data[p + c] * alpha;
        rows[at + 3] += alpha;
        p += 4;
      }
      at += 4;
    }
  const to = new ImageData(width, height);
  const sums = new Float32Array(width * 4);
  for (const [y, { first, weights }] of blends(from.height, height, smooth).entries()) {
    sums.fill(0);
    for (const [k, weight] of weights.entries()) {
      const row = (first + k) * width * 4;
      for (let i = 0; i < sums.length; i++) sums[i] += rows[row + i] * weight;
    }
    for (let i = 0; i < sums.length; i += 4) {
      const alpha = sums[i + 3];
      if (!alpha) continue;
      const at = y * width * 4 + i;
      for (let c = 0; c < 3; c++) to.data[at + c] = sums[i + c] / alpha;
      to.data[at + 3] = alpha;
    }
  }
  return to;
}

/** Laid out in the page, where its fonts are. */
function widthOf(text: string, font: string): number {
  const span = document.createElement('span');
  span.style.cssText = `position: absolute; visibility: hidden; white-space: pre; font: ${font}`;
  span.textContent = text;
  document.body.append(span);
  const { width } = span.getBoundingClientRect();
  span.remove();
  return width;
}

export class CanvasRenderingContext2D {
  imageSmoothingEnabled = true;
  imageSmoothingQuality = 'low';
  font = '10px sans-serif';
  constructor(readonly canvas: HTMLCanvasElement) {}
  measureText(text: string) {
    return { width: widthOf(text, this.font) };
  }
  createImageData(width: number, height: number) {
    return new ImageData(width, height);
  }
  getImageData(x: number, y: number, width: number, height: number) {
    return take(pixelsOf(this.canvas), x, y, width, height);
  }
  putImageData(from: ImageData, x: number, y: number) {
    put(pixelsOf(this.canvas), from, Math.trunc(x), Math.trunc(y));
    noteDrawn(this.canvas);
  }
  clearRect(x: number, y: number, width: number, height: number) {
    this.putImageData(new ImageData(Math.round(width), Math.round(height)), Math.round(x), Math.round(y));
  }
  drawImage(source: ImageBitmap | HTMLCanvasElement, ...args: number[]) {
    const { width, height } = source;
    const whole = [0, 0, width, height];
    const sides = args.length > 4 ? args : [...whole, ...args];
    // To whole pixels, as nothing here draws a part of one.
    const [x, y, partWidth, partHeight, toX, toY, toWidth = width, toHeight = height] = sides.map(Math.round);
    if (toWidth < 1 || toHeight < 1 || partWidth < 1 || partHeight < 1) return;
    if (source instanceof ImageBitmap && source.id) {
      const rgba = host.readBitmap(source.id, x, y, partWidth, partHeight, toWidth, toHeight);
      if (rgba) this.putImageData(new ImageData(new Uint8ClampedArray(rgba.buffer as ArrayBuffer), toWidth), toX, toY);
      return;
    }
    const pixels = source instanceof ImageBitmap ? source.pixels : pixelsOf(source);
    if (!pixels) return;
    const part = resize(take(pixels, x, y, partWidth, partHeight), toWidth, toHeight, this.imageSmoothingEnabled);
    this.putImageData(part, toX, toY);
  }
}

export interface AssEvent {
  /** As Matroska carries it: `ReadOrder, Layer, Style, Name, ..., Text`. */
  text: string;
  startMs: number;
  endMs: number;
}

/** How the user's look replaces a script's own, with colours as libass takes them: RGBA, the alpha counting transparency. */
export interface AssStyle {
  how: 'none' | 'scale' | 'force';
  /** Of the system's fonts; libass's own without one. */
  fontFamily?: string;
  color: number;
  outlineColor: number;
  backColor: number;
  outline: number;
  shadow: number;
  borderStyle: number;
  bold: boolean;
}

/** Subtitles that libass draws in the host, at the canvas's size, as the video's clock reaches them. */
export class LibassContext {
  #opened = '';
  /** What was asked before the canvas was in the document. */
  #waiting: ((node: number) => void)[] = [];
  constructor(readonly canvas: HTMLCanvasElement) {
    canvas.onCopy = canvas.onResize = () => this.#open();
  }
  #open(): number {
    const { number, width, height } = this.canvas;
    if (!number) return 0;
    const opened = `${number} ${width} ${height}`;
    if (opened !== this.#opened) {
      this.#opened = opened;
      this.canvas.picture = host.assOpen!(number, width, height) ?? '';
      wake();
    }
    for (const order of this.#waiting.splice(0)) order(number);
    return number;
  }
  #order(order: (node: number) => void) {
    const node = this.#open();
    if (node) order(node);
    else this.#waiting.push(order);
  }
  /** A track's header, whose events come by `addEvents`, or a whole script. */
  setTrack(data: Uint8Array, isWhole = false) {
    this.#order((node) => host.assTrack!(node, data, isWhole));
  }
  addEvents(events: AssEvent[]) {
    const times = new Float64Array(events.flatMap((e) => [e.startMs, e.endMs - e.startMs]));
    const lines = events.map((e) => e.text.replaceAll('\n', '\\N')).join('\n');
    this.#order((node) => host.assEvents!(node, lines, times));
  }
  addFonts(fonts: Uint8Array[]) {
    for (const [i, font] of fonts.entries()) this.#order((node) => host.assFont!(node, `font${i}`, font));
  }
  addFontFiles(paths: string[]) {
    if (paths.length) this.#order((node) => host.assFontFiles!(node, paths.join('\n')));
  }
  /** Which a script's sizes and its lines' times go by. */
  setVideo(width: number, height: number, frameRate: number) {
    this.#order((node) => {
      host.assSet!(node, 'video', width, height);
      host.assSet!(node, 'frameRate', frameRate);
    });
  }
  /** Shows the lines this much later. */
  setDelay(ms: number) {
    this.#order((node) => host.assSet!(node, 'delay', ms));
  }
  /** Percent of the height from the bottom where lines the script leaves unplaced sit. */
  setLinePosition(percent: number) {
    this.#order((node) => host.assSet!(node, 'linePosition', percent));
  }
  /** How many pixels of the picture lie past each side of the canvas, where it is cropped: lines the script leaves unplaced fit what shows. */
  setSides(pixels: number) {
    this.#order((node) => host.assSet!(node, 'sides', pixels));
  }
  setFontScale(scale: number) {
    this.#order((node) => host.assSet!(node, 'fontScale', scale));
  }
  setStyle(s: AssStyle) {
    this.#order((node) => host.assStyle!(node, s.how, s.fontFamily ?? '', s.color, s.outlineColor, s.backColor, s.outline, s.shadow, s.borderStyle, s.bold));
  }
  /** Where the video is and how fast it moves: 0 while paused. Lines move on with it until it's set again. */
  setClock(positionMs: number, rate: number) {
    this.#order((node) => host.assClock!(node, positionMs, rate));
  }
  close() {
    if (this.canvas.number && this.#opened) host.assClose!(this.canvas.number);
    this.#opened = '';
    this.#waiting = [];
    this.canvas.onCopy = this.canvas.onResize = undefined;
    contexts.delete(this.canvas);
  }
}

const contexts = new WeakMap<HTMLCanvasElement, CanvasRenderingContext2D | LibassContext>();
Object.assign(HTMLCanvasElement.prototype, {
  getContext(this: HTMLCanvasElement, kind: string) {
    const make = kind === '2d' ? CanvasRenderingContext2D : kind === 'libass' && host.assOpen ? LibassContext : null;
    if (!make) return null;
    const context = contexts.get(this) ?? new make(this);
    if (!(context instanceof make)) return null;
    contexts.set(this, context);
    return context;
  },
  toDataURL(this: HTMLCanvasElement) {
    const { width, height, data } = pixelsOf(this);
    return `data:image/png;base64,${toBase64(host.encodePicture(width, height, data))}`;
  },
  toBlob(this: HTMLCanvasElement, give: (blob: Blob | null) => void) {
    const { width, height, data } = pixelsOf(this);
    const blob = width && height ? new Blob([host.encodePicture(width, height, data)], { type: 'image/png' }) : null;
    queueTask(() => give(blob));
  },
});
