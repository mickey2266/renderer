/** What `crates/browser/src/calls.rs` answers. Nodes go by number, 0 being none. */
interface Host {
  /** Where `rect` and `metrics` put their answers. The last is 1 while the page wants a frame. */
  readonly numbers: Float64Array;

  createElement(node: number, tag: string, isSvg: boolean): void;
  createText(node: number, text: string): void;
  setText(node: number, text: string): void;
  /** A `<style>`'s rules, apart from its text. */
  setRules(node: number, css: string): void;
  setAttribute(node: number, name: string, value?: string): void;
  setStyle(node: number, property: string, value?: string): void;
  setSheet(node: number, path: string): void;
  isFont(data: Uint8Array): boolean;
  addFontFace(face: number, family: string, data: Uint8Array, weight: number, isItalic: boolean): void;
  removeFontFace(face: number): void;
  insert(parent: number, node: number, before: number): void;
  remove(node: number): void;
  forget(node: number): void;
  setFocus(node: number): void;
  pressAt(x: number, y: number): void;
  unpress(): void;

  /** Left, top, width and height. */
  rect(node: number): void;
  isDisplayed(node: number): boolean;
  /** Pairs: scroll position, scroll size, client size, offset and offset size. */
  metrics(node: number): void;
  scrollTo(node: number, x: number, y: number): void;
  /** Has a finger scroll a node, along the axes given, from when it was at `x` and `y`. Then the page follows. */
  grabScroll(touch: number, node: number, across: boolean, down: boolean, x: number, y: number): void;
  /** Keeps a finger from scrolling. */
  releaseScroll(touch: number): void;
  /** Whether a finger stopped something that was flung. */
  hasStoppedFling(touch: number): boolean;
  /** Says that a script has scrolled a node, which stops a fling of it. */
  placeScroll(node: number): void;
  stopFling(): void;
  /** The finger has left, and nothing more is asked of it. */
  forgetTouch(touch: number): void;
  computedStyle(node: number, property: string): string;
  /**
   * Plays values, one to a line, at even steps from `start` to `end` without the page. False for properties or
   * values it can't do that with.
   */
  animate(node: number, animation: number, property: string, values: string, start: number, end: number, repeats: boolean): boolean;
  /** Leaves the node's properties as they are. */
  stopAnimating(node: number, animation: number): void;
  /** Of what `rect` and the like answer with, in ms. */
  time(): number;
  supports(condition: string): boolean;
  /** A transform list's numbers, m11 to m44, then 1 if it is 2D. None if it doesn't parse or has relative lengths. */
  parseTransform(text: string): number[] | undefined;
  /** A line for each property on its way to another value: its name, a tab and that value. */
  transitions(node: number): string;
  /** Whether a style sheet's animation runs on the node or in it. */
  isAnimated(node: number): boolean;
  /** Keeps what the root and the nodes in it look like, each without the others, to show as `old`. False if it can't. */
  keepViews(nodes: string): boolean;
  /** Shows `overlay` in place of the page. Each line has a node in it, `old` or `new`, and the node it shows. */
  showViews(overlay: number, views: string): void;
  endViews(): void;
  watchSize(node: number, isWatched: boolean): void;
  matches(node: number, selector: string): boolean;
  closest(node: number, selector: string): number;
  offsetParent(node: number): number;
  query(within: number, selector: string): number;
  queryAll(within: number, selector: string): number[];
  atPoint(x: number, y: number): number;

  runScript(id: number, path: string): void;
  read(path: string): Uint8Array | undefined;
  fetch(id: number, method: string, url: string, headers: string, body: Uint8Array): void;
  loadPicture(id: number, url: string | undefined, file?: Uint8Array, name?: string): void;
  preparePicture(id: number, name: string, width: number, height: number): void;
  openBitmap(id: number, name: string): void;
  readBitmap(id: number, x: number, y: number, width: number, height: number, toWidth: number, toHeight: number): Uint8Array | undefined;
  closeBitmap(id: number): void;
  showCanvas(node: number, width: number, height: number, rgba: Uint8ClampedArray): string;
  /** As a PNG. */
  encodePicture(width: number, height: number, rgba: Uint8ClampedArray): Uint8Array;
  /** Starts libass for a canvas, or gives it another size; the picture it shows, unless libass can't start. Only in hosts with libass, as are the other `ass` calls. */
  assOpen?(node: number, width: number, height: number): string | undefined;
  /** A track's header, whose events come by `assEvents`, or a whole script. */
  assTrack?(node: number, data: Uint8Array, isWhole: boolean): void;
  /** Events as Matroska carries them, a line each, with a start and a duration each in ms. */
  assEvents?(node: number, lines: string, times: Float64Array): void;
  assFont?(node: number, name: string, data: Uint8Array): void;
  /** Font files' paths, a line each. */
  assFontFiles?(node: number, paths: string): void;
  /** `video` (width, height), `frameRate`, `delay` in ms, `linePosition` in percent from the bottom, `fontScale` or `threads`. */
  assSet?(node: number, name: string, value: number, other?: number): void;
  /** `none`, `scale` or `force`, a CSS `font-family` list, and colours as libass takes them. */
  assStyle?(node: number, how: string, fontFamily: string, color: number, outlineColor: number, backColor: number, outline: number, shadow: number, borderStyle: number, bold: boolean): void;
  /** Where the video is, in ms, and how fast it moves: 0 while paused. */
  assClock?(node: number, positionMs: number, rate: number): void;
  assClose?(node: number): void;
  /** Whether the GPU draws them from their masks, or the CPU blends them. */
  assOnGpu?(onGpu: boolean): void;
  connect(id: number, url: string): void;
  send(id: number, text: string): void;
  disconnect(id: number): void;

  storage(): string | undefined;
  setStorage(text: string): void;
  database(id: number, kind: string, store: string, key: string, value: string): void;

  post(text: string): void;
  openLink(url: string): void;
  /** Starts the page again once the script returns. */
  reload(): void;
  /**
   * Whether the text changed. `op` is `insert` (`text`), `compose` (`text`, the caret `a` into it), `endCompose`,
   * `delete` (forward if `a`, a word if `b`), `move` (to `text`, extending if `a`), `select` (`a` to `b`), `selectAll`
   * or `point` (`a`, `b` in the window: `caret`, `word` or `extend` by `text`). Offsets count UTF-16 units.
   */
  editField(node: number, op: string, a: number, b: number, text: string): boolean;
  /** The value, with what is being composed in it; `numbers` has the selection's anchor and focus, then what is being composed or -1s. */
  fieldState(node: number): string | undefined;
  selectedText(node: number): string | undefined;
  /**
   * The field the app hears of, 0 for none: its type, `inputmode`, `autocomplete`, `enterkeyhint` and `autocapitalize`
   * between tabs, then its form's other fields, a line each with a number, a type and `autocomplete`.
   */
  focusField(node: number, about: string, others: string): void;
  keyboard(shows: boolean): void;
  editMenu(shows: boolean): void;
  copy(text: string): boolean;
  /** Its answer comes to `hostPasted`. */
  paste(): boolean;
  pickFiles(multiple: boolean, accept: string): boolean;

  now(): number;
  log(text: string): void;
  encode(text: string): Uint8Array;
  decode(bytes: Uint8Array): string;
  /** `deflate`, `deflate-raw` or `gzip`. None for data that doesn't unpack. */
  inflate(format: string, data: Uint8Array): Uint8Array | undefined;
  random(count: number): Uint8Array;
  parseUrl(url: string, base?: string): string | undefined;
  changeUrl(url: string, part: string, value: string): string | undefined;

  /** Only in builds that can be inspected. */
  reply?(text: string): void;
}

declare global {
  const host: Host;
}

export const global = globalThis as unknown as Record<string, unknown>;

/** Functions the host calls by name. */
export function expose(functions: Record<string, (...args: never[]) => unknown>): void {
  Object.assign(global, functions);
}

export function define(name: string, value: unknown): void {
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
}

/** The window's size in CSS pixels, and how many device pixels one of those is. */
export let WIDTH = host.numbers[0];
export let HEIGHT = host.numbers[1];
export let RATIO = host.numbers[2];
export function setShape(width: number, height: number, ratio: number): void {
  [WIDTH, HEIGHT, RATIO] = [width, height, ratio];
}
/** 0 for no pointer, 1 for a finger, 2 for a mouse. */
export const POINTER = host.numbers[3];
export const LONG_PRESS_MS = host.numbers[4];
