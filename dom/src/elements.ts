import { Element, HTML, SVGElement, reflect, reflectFlags } from './element';
import { Event, EventTarget } from './events';
import { DOMException } from './exceptions';
import { Metric, metricOf } from './geometry';
import { resolveUrl } from './location';
import { File, FileList } from './data';
import { RATIO, expose } from './host';
import { loadedPicture, loadPicture, preparePicture, type Picture } from './pictures';
import { pathInApp, runScript } from './scripts';
import { CSSStyleSheet } from './style';
import { queueTask, wake } from './tasks';
import { DocumentFragment, nodeOf, numberOf } from './tree';

export class HTMLElement extends Element {
  constructor(tag = 'div') {
    super(tag, HTML);
  }
  /** Its text without that of elements that are never shown. */
  get innerText(): string {
    return this.childNodes.map((child) => (child instanceof HTMLElement ? (child.canCopy() && child.localName !== 'style' ? child.innerText : '') : (child.textContent ?? ''))).join('');
  }
  set innerText(value) {
    this.textContent = value;
  }
  get isContentEditable() {
    return ['', 'true'].includes(this.getAttribute('contenteditable') ?? 'false');
  }
  get draggable() {
    return this.getAttribute('draggable') === 'true';
  }
  set draggable(value) {
    this.setAttribute('draggable', value);
  }
  get offsetLeft() {
    return Math.round(metricOf(this, Metric.OffsetLeft));
  }
  get offsetTop() {
    return Math.round(metricOf(this, Metric.OffsetTop));
  }
  get offsetWidth() {
    return Math.round(metricOf(this, Metric.OffsetWidth));
  }
  get offsetHeight() {
    return Math.round(metricOf(this, Metric.OffsetHeight));
  }
  /** What `offsetLeft` and `offsetTop` are measured from: null for the body, as a walk up the parents ends there. */
  get offsetParent(): Element | null {
    const node = numberOf(this);
    return node ? (nodeOf(host.offsetParent(node)) as Element | null) : null;
  }
}
reflect(HTMLElement, { title: 'title', lang: 'lang', dir: 'dir' });
reflectFlags(HTMLElement, ['hidden', 'inert', 'autofocus']);

/** A property that gives an attribute's address whole. */
function reflectUrl(Class: { prototype: Element }, name: string) {
  Object.defineProperty(Class.prototype, name, {
    configurable: true,
    enumerable: true,
    get(this: Element) {
      const value = this.getAttribute(name);
      return value === null ? '' : resolveUrl(value);
    },
    set(this: Element, value: unknown) {
      this.setAttribute(name, value);
    },
  });
}

export class HTMLAnchorElement extends HTMLElement {
  declare href: string;
}
reflectUrl(HTMLAnchorElement, 'href');
reflect(HTMLAnchorElement, { target: 'target', rel: 'rel', download: 'download' });

export class HTMLButtonElement extends HTMLElement {
  declare disabled: boolean;
  get type() {
    return this.getAttribute('type') ?? 'submit';
  }
  set type(value) {
    this.setAttribute('type', value);
  }
  get form() {
    return this.closest('form') as HTMLFormElement | null;
  }
}
reflect(HTMLButtonElement, { name: 'name', value: 'value' });
reflectFlags(HTMLButtonElement, ['disabled']);

let picking: ((files: File[]) => void) | null = null;

expose({
  /** A name, a type and the bytes for each file picked: none when none were. */
  hostPicked(...parts: (string | Uint8Array)[]) {
    const files: File[] = [];
    for (let i = 0; i + 2 < parts.length; i += 3) files.push(new File([parts[i + 2] as Uint8Array], parts[i] as string, { type: parts[i + 1] as string }));
    const done = picking;
    picking = null;
    done?.(files);
  },
});

export class HTMLInputElement extends HTMLElement {
  declare disabled: boolean;
  declare multiple: boolean;
  declare readOnly: boolean;
  #value: string | null = null;
  #checked: boolean | null = null;
  #files = new FileList();
  get value(): string {
    if (this.type === 'file') return this.#files.length ? `C:\\fakepath\\${this.#files[0].name}` : '';
    return this.#value ?? this.defaultValue;
  }
  set value(value: unknown) {
    if (this.type === 'file') {
      if (!value) this.#files = new FileList();
      return;
    }
    this.#value = String(value ?? '');
    if (this.number) host.setAttribute(this.number, 'value', this.#value);
    wake();
  }
  get defaultValue() {
    return this.getAttribute('value') ?? '';
  }
  set defaultValue(value) {
    this.setAttribute('value', value);
  }
  get checked(): boolean {
    return this.#checked ?? this.defaultChecked;
  }
  set checked(value) {
    this.#checked = !!value;
    if (this.number) host.setAttribute(this.number, 'checked', value ? '' : undefined);
    wake();
  }
  get defaultChecked() {
    return this.hasAttribute('checked');
  }
  set defaultChecked(value) {
    this.toggleAttribute('checked', !!value);
  }
  override copy() {
    super.copy();
    if (this.#value !== null) host.setAttribute(this.number, 'value', this.#value);
    if (this.#checked !== null) host.setAttribute(this.number, 'checked', this.#checked ? '' : undefined);
  }
  get type() {
    return this.getAttribute('type') ?? 'text';
  }
  set type(value) {
    this.setAttribute('type', value);
  }
  get inputMode() {
    return this.getAttribute('inputmode') ?? '';
  }
  get form() {
    return this.closest('form') as HTMLFormElement | null;
  }

  #ends(): [number, number] {
    if (this.number && host.fieldState(this.number) !== undefined) return [host.numbers[0], host.numbers[1]];
    const end = this.value.length;
    return [end, end];
  }
  get selectionStart() {
    return Math.min(...this.#ends());
  }
  set selectionStart(start: number) {
    this.setSelectionRange(start, Math.max(start, this.selectionEnd));
  }
  get selectionEnd() {
    return Math.max(...this.#ends());
  }
  set selectionEnd(end: number) {
    this.setSelectionRange(Math.min(this.selectionStart, end), end);
  }
  get selectionDirection() {
    const [anchor, focus] = this.#ends();
    return anchor > focus ? 'backward' : 'forward';
  }
  get files(): FileList | null {
    return this.type === 'file' ? this.#files : null;
  }
  set files(files: FileList | null) {
    if (this.type === 'file' && files) this.#files = files;
  }
  showPicker() {
    if (this.type !== 'file' || this.disabled || picking || !host.pickFiles(this.multiple, this.getAttribute('accept') ?? '')) return;
    picking = (files) => {
      if (!files.length) return void this.dispatchEvent(new Event('cancel', { bubbles: true }));
      this.#files = new FileList(files);
      this.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
      this.dispatchEvent(new Event('change', { bubbles: true }));
    };
  }
  setSelectionRange(start: number, end: number, direction = 'none') {
    if (!this.number) return;
    const length = this.value.length;
    const [from, to] = [Math.min(Math.max(0, start), length), Math.min(Math.max(0, end, start), length)];
    const [anchor, focus] = direction === 'backward' ? [to, from] : [from, to];
    host.editField(this.number, 'select', anchor, focus, '');
    wake();
  }
  select() {
    if (!this.number) return;
    host.editField(this.number, 'selectAll', 0, 0, '');
    wake();
  }
}
reflect(HTMLInputElement, { name: 'name', placeholder: 'placeholder', min: 'min', max: 'max', step: 'step', accept: 'accept', autocomplete: 'autocomplete' });
reflectFlags(HTMLInputElement, ['disabled', 'multiple', 'readOnly', 'required']);

export class HTMLTextAreaElement extends HTMLInputElement {
  override get type() {
    return 'textarea';
  }
}
export class HTMLSelectElement extends HTMLInputElement {
  get options() {
    return this.querySelectorAll('option');
  }
}
export class HTMLOptionElement extends HTMLInputElement {}
// Libraries take the setter from each kind's own prototype, to set a value past React.
const VALUE = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!;
for (const Class of [HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement]) Object.defineProperty(Class.prototype, 'value', VALUE);

export class HTMLLabelElement extends HTMLElement {
  declare htmlFor: string;
}
reflect(HTMLLabelElement, { htmlFor: 'for' });

export class HTMLFormElement extends HTMLElement {
  requestSubmit() {
    this.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  }
  reset() {}
}

export class HTMLStyleElement extends HTMLElement {
  #sheet: CSSStyleSheet | null = null;
  get sheet() {
    return this.isConnected ? (this.#sheet ??= new CSSStyleSheet(this)) : null;
  }
  override inserted() {
    this.#sheet = null;
  }
}

export class HTMLLinkElement extends HTMLElement {
  declare href: string;
  get #isSheet() {
    return this.getAttribute('rel') === 'stylesheet';
  }
  override canCopy() {
    return this.#isSheet;
  }
  override copy() {
    host.createElement(this.number, 'style', false);
    host.setSheet(this.number, pathInApp(this.href));
    queueTask(() => this.dispatchEvent(new Event('load')));
  }
}
reflectUrl(HTMLLinkElement, 'href');
reflect(HTMLLinkElement, { rel: 'rel', media: 'media', as: 'as' });

export class HTMLScriptElement extends HTMLElement {
  declare src: string;
  #hasRun = false;
  override inserted() {
    if (this.#hasRun || !this.isConnected || this.ownerDocument!.readyState === 'loading') return;
    this.#hasRun = true;
    runScript(this);
  }
}
reflectUrl(HTMLScriptElement, 'src');
reflect(HTMLScriptElement, { type: 'type', charset: 'charset', crossOrigin: 'crossorigin', integrity: 'integrity' });
reflectFlags(HTMLScriptElement, ['defer', 'async', 'noModule']);

export class HTMLTemplateElement extends HTMLElement {
  readonly content = new DocumentFragment();
}

export class HTMLIFrameElement extends HTMLElement {}
reflectUrl(HTMLIFrameElement, 'src');

export class HTMLMetaElement extends HTMLElement {}
reflect(HTMLMetaElement, { name: 'name', content: 'content' });

export class HTMLCanvasElement extends HTMLElement {
  /** Set while it has been drawn on but has no copy, or while its context is the host's. */
  onCopy?: () => void;
  onResize?: () => void;
  override copy() {
    super.copy();
    this.onCopy?.();
  }
  protected override attributeChanged(name: string) {
    if (name === 'width' || name === 'height') this.onResize?.();
  }
  get width(): number {
    return Number.parseInt(this.getAttribute('width') ?? '', 10) || 300;
  }
  set width(value) {
    this.setAttribute('width', value);
  }
  get height(): number {
    return Number.parseInt(this.getAttribute('height') ?? '', 10) || 150;
  }
  set height(value) {
    this.setAttribute('height', value);
  }
}

/** Players belong to the app around the page, so these never play. */
export class HTMLMediaElement extends HTMLElement {
  paused = true;
  ended = false;
  currentTime = 0;
  duration = NaN;
  volume = 1;
  muted = false;
  readyState = 0;
  error = null;
  readonly textTracks = Object.assign(new EventTarget(), { length: 0 });
  canPlayType() {
    return '';
  }
  load() {}
  play() {
    return Promise.reject(new DOMException('The element has no supported sources.', 'NotSupportedError'));
  }
  pause() {}
}
reflectUrl(HTMLMediaElement, 'src');
export class HTMLVideoElement extends HTMLMediaElement {}
export class HTMLAudioElement extends HTMLMediaElement {}

export class HTMLImageElement extends HTMLElement {
  declare src: string;
  naturalWidth = 0;
  naturalHeight = 0;
  complete = true;

  protected override attributeChanged(name: string, value: string | null) {
    if (name !== 'src') return;
    if (!value) return this.#show('');
    const url = this.src;
    const held = loadedPicture(url);
    this.complete = false;
    if (held) void this.#take(held);
    // Not before the code that set it is done.
    void loadPicture(url).then((picture) => queueTask(() => {
      if (this.src !== url) return;
      if (!held) void this.#take(picture);
      this.dispatchEvent(new Event(picture ? 'load' : 'error'));
    }));
  }
  async #take(picture: Picture | null) {
    this.complete = true;
    this.naturalWidth = picture?.width ?? 0;
    this.naturalHeight = picture?.height ?? 0;
    if (!picture) return;
    const { src } = this;
    // Nothing is drawn of one that isn't decoded.
    if (this.picture && this.picture !== picture.name) await this.#decode(picture);
    if (this.src === src) this.#show(picture.name);
  }
  async #decode(picture: Picture) {
    const across = Math.max(this.offsetWidth, (this.offsetHeight * picture.width) / picture.height) * RATIO;
    if (across) await preparePicture(picture, Math.min(picture.width, Math.round(across)));
  }
  #show(name: string) {
    this.picture = name;
    if (this.number) host.setAttribute(this.number, 'src', name || undefined);
    wake();
  }
  get currentSrc() {
    return this.src;
  }
  get width(): number {
    return this.isConnected ? this.offsetWidth : this.naturalWidth;
  }
  set width(value) {
    this.setAttribute('width', value);
  }
  get height(): number {
    return this.isConnected ? this.offsetHeight : this.naturalHeight;
  }
  set height(value) {
    this.setAttribute('height', value);
  }
  get x() {
    return this.getBoundingClientRect().x;
  }
  get y() {
    return this.getBoundingClientRect().y;
  }
  async decode() {
    const picture = await loadPicture(this.src);
    if (!picture) throw new DOMException('The source image cannot be decoded.', 'EncodingError');
    await this.#decode(picture);
  }
}
reflectUrl(HTMLImageElement, 'src');
reflect(HTMLImageElement, {
  alt: 'alt',
  srcset: 'srcset',
  sizes: 'sizes',
  loading: 'loading',
  decoding: 'decoding',
  fetchPriority: 'fetchpriority',
  crossOrigin: 'crossorigin',
  referrerPolicy: 'referrerpolicy',
});

/** `<image>` and `<feImage>`. */
export class SVGImageElement extends SVGElement {
  override readonly pictureAttribute = 'href';
  protected override attributeChanged(name: string, value: string | null) {
    if (name !== 'href' || !value) return;
    void loadPicture(resolveUrl(value)).then((picture) => {
      if (!picture || this.getAttribute('href') !== value) return;
      this.picture = picture.name;
      if (this.number) host.setAttribute(this.number, 'href', picture.name);
      wake();
    });
  }
}

export const CLASSES: Record<string, new (tag: string) => HTMLElement> = {
  a: HTMLAnchorElement,
  audio: HTMLAudioElement,
  button: HTMLButtonElement,
  canvas: HTMLCanvasElement,
  form: HTMLFormElement,
  iframe: HTMLIFrameElement,
  img: HTMLImageElement,
  input: HTMLInputElement,
  label: HTMLLabelElement,
  link: HTMLLinkElement,
  meta: HTMLMetaElement,
  option: HTMLOptionElement,
  script: HTMLScriptElement,
  select: HTMLSelectElement,
  style: HTMLStyleElement,
  template: HTMLTemplateElement,
  textarea: HTMLTextAreaElement,
  video: HTMLVideoElement,
};
