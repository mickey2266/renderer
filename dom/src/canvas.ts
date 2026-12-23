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

/** A title's art blurred and darkened, to lie behind a page. */
export interface ArtworkWash {
  bitmap: ImageBitmap;
  /** The colour along its bottom edge, as `#rrggbb`. */
  tint: string;
  /** A dark, quiet shade of its overall colour. */
  panel: string;
}

const washing = new Map<number, (wash: ArtworkWash | null) => void>();

expose({
  hostWash(id: number, width?: number, tint = '', panel = '', rgba?: Uint8Array) {
    const pixels = rgba && new ImageData(new Uint8ClampedArray(rgba.buffer as ArrayBuffer, rgba.byteOffset, rgba.length), width!);
    washing.get(id)?.(pixels ? { bitmap: new ImageBitmap(pixels.width, pixels.height, 0, pixels), tint, panel } : null);
    washing.delete(id);
  },
});

/** Made in the host, as a page here has no worker to make it in; null where the art can't be had. */
export const artworkWash = (url: string) =>
  new Promise<ArtworkWash | null>((resolve) => {
    const id = ++lastId;
    washing.set(id, resolve);
    host.makeWash(id, new URL(url, document.baseURI).href);
  });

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

/** Part of some pixels, at another size by taking the nearest. */
function take(from: ImageData, x: number, y: number, width: number, height: number, toWidth = width, toHeight = height): ImageData {
  const to = new ImageData(toWidth, toHeight);
  const copy = (fromX: number, fromY: number, count: number, at: number) => {
    const start = (fromY * from.width + fromX) * 4;
    to.data.set(from.data.subarray(start, start + count * 4), at * 4);
  };
  for (let row = 0; row < toHeight; row++) {
    const fromRow = Math.floor(y + (row * height) / toHeight);
    if (width === toWidth) copy(x, fromRow, width, row * toWidth);
    else for (let i = 0; i < toWidth; i++) copy(Math.floor(x + (i * width) / toWidth), fromRow, 1, row * toWidth + i);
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
    const to = pixelsOf(this.canvas);
    const width = Math.min(from.width, to.width - x);
    for (let row = 0; row < Math.min(from.height, to.height - y); row++) {
      const start = row * from.width * 4;
      to.data.set(from.data.subarray(start, start + width * 4), ((y + row) * to.width + x) * 4);
    }
    noteDrawn(this.canvas);
  }
  clearRect(x: number, y: number, width: number, height: number) {
    this.putImageData(new ImageData(width, height), x, y);
  }
  drawImage(source: ImageBitmap | HTMLCanvasElement, ...args: number[]) {
    const { width, height } = source;
    const whole = [0, 0, width, height];
    const [x, y, partWidth, partHeight, toX, toY, toWidth = width, toHeight = height] = args.length > 4 ? args : [...whole, ...args];
    if (source instanceof ImageBitmap && source.id) {
      const rgba = host.readBitmap(source.id, x, y, partWidth, partHeight, toWidth, toHeight);
      if (rgba) this.putImageData(new ImageData(new Uint8ClampedArray(rgba.buffer as ArrayBuffer), toWidth), toX, toY);
      return;
    }
    const pixels = source instanceof ImageBitmap ? source.pixels : pixelsOf(source);
    if (pixels) this.putImageData(take(pixels, x, y, partWidth, partHeight, toWidth, toHeight), toX, toY);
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
  setFontScale(scale: number) {
    this.#order((node) => host.assSet!(node, 'fontScale', scale));
  }
  setStyle(s: AssStyle) {
    this.#order((node) => host.assStyle!(node, s.how, s.color, s.outlineColor, s.backColor, s.outline, s.shadow, s.borderStyle, s.bold));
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
  /** A PNG whatever is asked for, as a browser gives for a type it can't write. */
  toBlob(this: HTMLCanvasElement, give: (blob: Blob | null) => void) {
    const { width, height, data } = pixelsOf(this);
    const blob = width && height ? new Blob([host.encodePicture(width, height, data)], { type: 'image/png' }) : null;
    queueTask(() => give(blob));
  },
});
