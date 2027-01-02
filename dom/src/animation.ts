/* `element.animate`. The CSS engine plays the sheet's own animations. */
import { document, Document } from './document';
import { Element, HTML, pseudoElements } from './element';
import { Event, EventTarget } from './events';
import { DOMException } from './exceptions';
import { expose } from './host';
import { nameOf, propertyOf } from './style';
import { currentFrame, run, wake } from './tasks';


type Easing = (x: number) => number;

function cubicBezier(x1: number, y1: number, x2: number, y2: number): Easing {
  const at = (a: number, b: number, t: number) => 3 * a * (1 - t) ** 2 * t + 3 * b * (1 - t) * t * t + t ** 3;
  return (x) => {
    if (x <= 0 || x >= 1) return Math.min(1, Math.max(0, x));
    let low = 0;
    let high = 1;
    let t = x;
    for (let i = 0; i < 24; i++) {
      const got = at(x1, x2, t);
      if (Math.abs(got - x) < 1e-4) break;
      if (got < x) low = t;
      else high = t;
      t = (low + high) / 2;
    }
    return at(y1, y2, t);
  };
}

function linearThrough(points: number[]): Easing {
  return (x) => {
    const at = Math.min(points.length - 1.0001, Math.max(0, x * (points.length - 1)));
    const i = Math.floor(at);
    return points[i] + (points[i + 1] - points[i]) * (at - i);
  };
}

const linear: Easing = (x) => x;
const easings = new Map<string, Easing>([
  ['linear', linear],
  ['ease', cubicBezier(0.25, 0.1, 0.25, 1)],
  ['ease-in', cubicBezier(0.42, 0, 1, 1)],
  ['ease-out', cubicBezier(0, 0, 0.58, 1)],
  ['ease-in-out', cubicBezier(0.42, 0, 0.58, 1)],
]);

function easingOf(name = 'linear'): Easing {
  let easing = easings.get(name);
  if (easing) return easing;
  const [, kind, list] = /^(cubic-bezier|linear)\(([^)]+)\)$/.exec(name) ?? [];
  const numbers = list?.split(',').map(parseFloat) ?? [];
  if (kind === 'cubic-bezier') easing = cubicBezier(numbers[0], numbers[1], numbers[2], numbers[3]);
  else easing = numbers.length > 1 ? linearThrough(numbers) : linear;
  easings.set(name, easing);
  return easing;
}

const NUMBER = /(-?\d*\.?\d+(?:e-?\d+)?)([a-z%]*)/gi;

/** A transform with every function at rest. */
const atRest = (transform: string) => transform.replace(/(\w+)\(([^)]*)\)/g, (_, f: string, args: string) => `${f}(${args.replace(NUMBER, f.startsWith('scale') ? '1' : '0')})`);

const inFull = (value: string) =>
  value.replace(/^inset\(([^()]*?)(\s+round\s[^()]*)?\)/, (_, sides: string, round = '') => {
    const [top, right = top, bottom = top, left = right] = sides.trim().split(/\s+/);
    return `inset(${top} ${right} ${bottom} ${left}${round})`;
  });

/** Between two values written alike, number by number. */
function mix(from: string, to: string, t: number): string {
  if (t >= 1) return to;
  const a = inFull(from === 'none' ? atRest(to) : from);
  const ends = [...inFull(to === 'none' ? atRest(from) : to).matchAll(NUMBER)];
  let i = 0;
  return a.replace(NUMBER, (start: string, number: string, unit: string) => {
    const [, end, endUnit] = ends[i++] ?? [];
    // A zero may have been given no unit.
    return end === undefined ? start : `${Number(number) + (Number(end) - Number(number)) * t}${unit || endUnit}`;
  });
}

interface Stop {
  at: number;
  value: string;
  ease: Easing;
}
type Keyframe = Record<string, unknown> & { offset?: number; easing?: string };
type Keyframes = Keyframe[] | (Record<string, unknown> & { offset?: number | number[]; easing?: string | string[] });

const NOT_PROPERTIES = new Set(['offset', 'easing', 'composite']);
const listOf = <T>(value: T | T[] | undefined): T[] => (value === undefined ? [] : Array.isArray(value) ? value : [value]);

function valueAt(stops: Stop[], progress: number): string {
  let i = 0;
  while (i < stops.length - 2 && stops[i + 1].at <= progress) i++;
  const from = stops[i];
  const to = stops[i + 1] ?? from;
  const t = Math.min(1, Math.max(0, (progress - from.at) / (to.at - from.at || 1)));
  return mix(from.value, to.value, from.ease(t));
}

/** Each property's values over the animation. */
function tracksOf(keyframes: Keyframes): Map<string, Stop[]> {
  const tracks = new Map<string, Stop[]>();
  const add = (name: string, stop: Stop) => {
    const property = propertyOf(name);
    tracks.set(property, [...(tracks.get(property) ?? []), stop]);
  };
  const place = (i: number, count: number) => i / (count - 1 || 1);
  if (Array.isArray(keyframes)) {
    keyframes.forEach((frame, i) => {
      for (const [name, value] of Object.entries(frame))
        if (!NOT_PROPERTIES.has(name)) add(name, { at: frame.offset ?? place(i, keyframes.length), value: String(value), ease: easingOf(frame.easing) });
    });
    return tracks;
  }
  const [offsets, names] = [listOf(keyframes.offset), listOf(keyframes.easing)];
  for (const [name, value] of Object.entries(keyframes)) {
    if (NOT_PROPERTIES.has(name)) continue;
    const values = listOf(value);
    values.forEach((v, i) => add(name, { at: offsets[i] ?? place(i, values.length), value: String(v), ease: easingOf(names[i]) }));
  }
  return tracks;
}

function framesOf(keyframes: Keyframes): Keyframe[] {
  const common = { easing: 'linear', composite: 'replace' };
  if (Array.isArray(keyframes)) return keyframes.map((frame, i) => ({ offset: i / (keyframes.length - 1 || 1), ...common, ...frame }));
  const frames: Keyframe[] = [];
  for (const [name, value] of Object.entries(keyframes)) {
    if (NOT_PROPERTIES.has(name)) continue;
    const values = listOf(value);
    values.forEach((v, i) => (frames[i] = { offset: i / (values.length - 1 || 1), ...common, ...frames[i], [name]: v }));
  }
  return frames;
}

export class KeyframeEffect {
  readonly #frames: Keyframe[];
  constructor(
    readonly target: Element | null,
    keyframes: Keyframes,
    readonly timing: Record<string, unknown> = {}
  ) {
    this.#frames = framesOf(keyframes);
  }
  getKeyframes() {
    return this.#frames;
  }
  getTiming() {
    return this.timing;
  }
  updateTiming() {}
  getComputedTiming(): Record<string, unknown> {
    return this.timing;
  }
}

/** One of the sheet's own transitions, which can be looked at but not steered. */
export class CSSTransition extends EventTarget {
  readonly playState = 'running';
  readonly effect: KeyframeEffect;
  constructor(
    target: Element,
    readonly transitionProperty: string,
    end: string
  ) {
    super();
    this.effect = new KeyframeEffect(target, [{}, { [nameOf(transitionProperty)]: end }]);
  }
  cancel() {}
  finish() {}
}

interface Timing {  id?: string;
  duration?: number | string;
  delay?: number;
  iterations?: number;
  fill?: string;
  easing?: string;
  pseudoElement?: string;
}

const running = new Set<Animation>();

const STEP_MS = 1000 / 60;
const MOST_STEPS = 120;
/** Of a step, by which a length can be off from rounding. The host counts the steps the same way. */
const SLACK = 1e-3;
let lastId = 0;

export class Animation extends EventTarget {
  readonly id: string;
  playState: 'running' | 'paused' | 'finished' | 'idle' = 'running';
  readonly playbackRate = 1;
  readonly timeline = document.timeline;
  readonly ready = Promise.resolve(this);
  readonly finished: Promise<Animation>;
  readonly effect: KeyframeEffect;
  readonly element: Element;
  readonly #tracks: Map<string, Stop[]>;
  readonly #duration: number;
  readonly #delay: number;
  readonly #length: number;
  readonly #fill: string;
  readonly #ease: Easing;
  readonly #number = ++lastId;
  /** Set by its first frame, as a browser's animations wait for one. */
  #started: number | null = null;
  /** Whether a script said when it started. It then did, whenever it is first shown, as one that carries another on has to. */
  #isTimed = false;
  /** Whether the host moves it without the page, and tried to. */
  #isHanded: boolean | undefined;
  #held: number | null = null;
  #settle!: { resolve(animation: Animation): void; reject(reason: unknown): void };

  constructor(element: Element, keyframes: Keyframes, options: number | Timing = {}) {
    super();
    const timing = typeof options === 'number' ? { duration: options } : options;
    const { id = '', delay = 0, iterations = 1, fill = 'none', easing = 'linear' } = timing as Timing;
    this.id = id;
    this.element = element;
    this.#tracks = tracksOf(keyframes);
    this.#duration = Number(timing.duration) || 0;
    this.#delay = delay;
    this.#length = iterations * this.#duration;
    this.#fill = fill;
    this.#ease = easingOf(easing);
    this.finished = new Promise((resolve, reject) => (this.#settle = { resolve, reject }));
    this.finished.catch(() => undefined);
    const about = { delay, duration: this.#duration, fill, iterations, easing };
    this.effect = new KeyframeEffect(element, keyframes, about);
    this.effect.getComputedTiming = () => {
      const localTime = this.currentTime;
      const progress = this.#progressAt(localTime - delay);
      return { ...about, progress, localTime, activeDuration: this.#length, endTime: delay + this.#length };
    };
    running.add(this);
    // What is read before the first frame sees it at its start.
    this.#show(0);
    wake();
  }

  #progressAt(time: number): number | null {
    if (time < 0 || time >= this.#length) return null;
    return this.#ease((time % this.#duration) / this.#duration);
  }
  get currentTime(): number {
    if (this.#held !== null) return this.#held;
    if (this.playState === 'finished') return this.#delay + this.#length;
    if (this.#started === null) return 0;
    return (this.#isHanded ? host.time() : currentFrame()) - this.#started;
  }
  set currentTime(time: number | null) {
    if (time === null) return;
    this.#takeBack();
    if (this.#held !== null) this.#held = Number(time);
    else this.#started = currentFrame() - time;
  }
  get startTime(): number | null {
    return this.#started;
  }
  set startTime(time) {
    this.#takeBack();
    if (time === null) return;
    this.#started = Number(time);
    this.#isTimed = true;
  }

  /** Says when the page has to be painted for it next. */
  advance(now: number): number {
    const started = (this.#started ??= now);
    const end = started + this.#delay + this.#length;
    if (now >= end) {
      this.#show(now - started);
      this.finish();
      return Infinity;
    }
    const isWaiting = now < started + this.#delay && !this.#fillsBackwards;
    if (isWaiting) return started + this.#delay;
    this.#isHanded ??= this.#hand(started);
    if (this.#isHanded) return end;
    this.#show(now - started);
    return now;
  }
  beginLate(late: number) {
    if (!this.#isTimed && this.#started === currentFrame()) this.#started += late;
  }
  get #fillsBackwards() {
    return ['backwards', 'both'].includes(this.#fill);
  }
  /** Has the host play it, which it only does for moves and fades. */
  #hand(started: number): boolean {
    const { number } = this.element;
    const repeats = this.#length === Infinity;
    if (!number || (!repeats && this.#length !== this.#duration)) return false;
    const lead = this.#fillsBackwards ? this.#delay : 0;
    const start = started + this.#delay - lead;
    const length = lead + this.#duration;
    const steps = Math.max(1, Math.min(MOST_STEPS, Math.ceil(length / STEP_MS - SLACK)));
    for (const [property, stops] of this.#tracks) {
      const values = Array.from({ length: steps + 1 }, (_, i) => {
        const time = Math.max(0, (i * length) / steps - lead);
        return valueAt(stops, this.#ease(Math.min(1, time / this.#duration)));
      });
      if (!host.animate(number, this.#number, property, values.join('\n'), start, start + length, repeats, this.#isTimed)) {
        host.stopAnimating(number, this.#number);
        return false;
      }
    }
    return true;
  }
  #takeBack() {
    if (this.#isHanded && this.element.number) host.stopAnimating(this.element.number, this.#number);
    this.#isHanded = undefined;
  }
  #show(elapsed: number) {
    const time = elapsed - this.#delay;
    if ((time < 0 && !this.#fillsBackwards) || !this.element.number) return;
    const progress = this.#progressAt(Math.max(0, time)) ?? this.#ease(1);
    for (const [property, stops] of this.#tracks) host.setStyle(this.element.number, property, valueAt(stops, progress));
  }
  /** Gives the element its own values back. */
  #clear() {
    running.delete(this);
    this.#takeBack();
    const { number, style } = this.element;
    if (number) for (const property of this.#tracks.keys()) host.setStyle(number, property, style.values.get(property));
    wake();
  }
  cancel() {
    if (this.playState === 'idle') return;
    this.playState = 'idle';
    this.#clear();
    this.#settle.reject(new DOMException('The user aborted a request.', 'AbortError'));
    this.dispatchEvent(new Event('cancel'));
  }
  finish() {
    if (this.playState === 'finished') return;
    this.playState = 'finished';
    if (['forwards', 'both'].includes(this.#fill)) {
      running.delete(this);
      this.#takeBack();
      this.#show(this.#delay + this.#length);
    } else this.#clear();
    this.#settle.resolve(this);
    this.dispatchEvent(new Event('finish'));
  }
  play() {
    if (this.#held !== null) this.#started = currentFrame() - this.#held;
    this.#held = null;
    this.playState = 'running';
    running.add(this);
    wake();
  }
  pause() {
    this.#held = this.currentTime;
    this.playState = 'paused';
    this.#takeBack();
    this.#show(this.#held);
  }
  reverse() {}
  persist() {}
  commitStyles() {}
  updatePlaybackRate() {}
}

export const isAnimatedIn = (top: Element) => [...running].some(({ element }) => top.contains(element));

/** Moves every animation on, and says when the page has to be painted for them next. */
export function playAnimations(now: number): number {
  document.timeline.currentTime = now;
  let next = Infinity;
  for (const animation of [...running])
    if (animation.playState === 'running') run(() => (next = Math.min(next, animation.advance(now))), [], 'in an animation');
  return next;
}

expose({
  /** What began with the last frame was first shown that many ms after it. */
  hostBeganLate(late: number) {
    for (const animation of running) animation.beginLate(late);
  },
});

Object.assign(Element.prototype, {
  animate(this: Element, keyframes: Keyframes, options?: number | Timing) {
    const pseudo = typeof options === 'object' && options.pseudoElement;
    return new Animation(pseudo ? (pseudoElements.get(pseudo) ?? new Element('', HTML)) : this, keyframes, options);
  },
  getAnimations(this: Element, options?: { subtree?: boolean }) {
    const own = this.number ? host.transitions(this.number).split('\n').filter(Boolean) : [];
    return [
      ...[...running].filter(({ element }) => element === this || (options?.subtree && this.contains(element))),
      ...own.map((line) => new CSSTransition(this, ...(line.split('\t') as [string, string]))),
    ];
  },
});
Object.assign(Document.prototype, { getAnimations: () => [...running] });
