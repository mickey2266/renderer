import { report } from './events';
import { define, expose } from './host';

type Callback = (...args: unknown[]) => unknown;
interface Timer {
  id: number;
  callback: Callback;
  args: unknown[];
  due: number;
  every: number | null;
}

const WANTS_FRAME = 15;

const tasks: (() => unknown)[] = [];
const timers = new Map<number, Timer>();
let frames = new Map<number, Callback>();
/** Those of the frame being made. */
let due = new Map<number, Callback>();
let lastId = 0;
let frameTime = 0;

let areFramesHeld = false;
/** The last thing run was a task: a timer that is due goes next. */
let wasTask = false;

export function wake(): void {
  host.numbers[WANTS_FRAME] = areFramesHeld ? 0 : 1;
}

export function holdFrames(areHeld: boolean): void {
  areFramesHeld = areHeld;
  wake();
}

export function queueTask(task: () => unknown): void {
  tasks.push(task);
}

/** Runs code of the page's, whose errors go no further. */
export function run(callback: Callback, args: unknown[], where: string): void {
  try {
    callback(...args);
  } catch (e) {
    report(e, where);
  }
}

function nextTimer(): Timer | undefined {
  let next: Timer | undefined;
  for (const timer of timers.values()) if (!next || timer.due < next.due) next = timer;
  return next;
}

expose({
  hostWake: wake,

  /**
   * Runs one thing that is due, or says how long until the next: 0 for at once, less for never. After running
   * something it is always asked again, as the promises it settled run only once this has returned, and a timer they
   * set would be slept through.
   */
  hostTask(): number {
    const now = host.now();
    const timer = tasks.length && !wasTask ? undefined : nextTimer();
    // In turns, as in a browser: a page that posts itself its next piece of work, as React does, always has a task
    // waiting, and its timers never ran until all of it was done.
    const isDue = !!timer && timer.due <= now;
    const task = isDue ? undefined : tasks.shift();
    wasTask = !!task;
    if (task) run(task, [], 'in a task');
    else if (isDue) {
      if (timer.every === null) timers.delete(timer.id);
      else timer.due = now + Math.max(4, timer.every);
      run(timer.callback, timer.args, 'in a timer');
    }
    if (task || isDue) return 0;
    const next = nextTimer();
    return next ? Math.max(0, next.due - host.now()) : -1;
  },

  hostFrameStart(now: number): number {
    host.numbers[WANTS_FRAME] = 0;
    frameTime = now;
    due = frames;
    frames = new Map();
    return due.size;
  },

  hostFrameCallback() {
    for (const [id, callback] of due) {
      due.delete(id);
      return run(callback, [frameTime], 'in an animation frame');
    }
  },
});

export function currentFrame(): number {
  return frameTime;
}

function setTimer(callback: unknown, ms: unknown, args: unknown[], every: number | null): number {
  const id = ++lastId;
  const f = typeof callback === 'function' ? (callback as Callback) : () => undefined;
  timers.set(id, { id, callback: f, args, due: host.now() + Math.max(0, Number(ms) || 0), every });
  return id;
}

export const setTimeout = (callback: unknown, ms?: unknown, ...args: unknown[]) => setTimer(callback, ms, args, null);
export const clearTimeout = (id: number) => void timers.delete(id);

let alarm = 0;

/** Has a frame made at a time, in place of the last one it was asked for. */
export function wakeAt(time: number): void {
  clearTimeout(alarm);
  if (time <= frameTime) wake();
  else if (time < Infinity) alarm = setTimeout(wake, time - host.time());
}

const IDLE_MS = 40;

define('setTimeout', setTimeout);
define('clearTimeout', clearTimeout);
define('setInterval', (callback: unknown, ms: unknown, ...args: unknown[]) => setTimer(callback, ms, args, Number(ms) || 0));
define('clearInterval', clearTimeout);
define('requestIdleCallback', (callback: Callback) => setTimer(() => callback({ didTimeout: false, timeRemaining: () => 8 }), IDLE_MS, [], null));
define('cancelIdleCallback', clearTimeout);
define('queueMicrotask', (callback: Callback) => void Promise.resolve().then(() => run(callback, [], 'in a microtask')));
export function requestAnimationFrame(callback: (time: number) => unknown): number {
  frames.set(++lastId, callback as Callback);
  wake();
  return lastId;
}

export const cancelAnimationFrame = (id: number) => void (frames.delete(id) || due.delete(id));

define('requestAnimationFrame', requestAnimationFrame);
define('cancelAnimationFrame', cancelAnimationFrame);
