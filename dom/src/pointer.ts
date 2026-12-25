import { document } from './document';
import { Event, MouseEvent, PointerEvent, Touch, TouchEvent, WheelEvent } from './events';
import { dragField, fieldAt, hideMenu, holdField, noteTap, tapField } from './fields';
import { Metric, metricOf } from './geometry';
import { LONG_PRESS_MS, expose } from './host';
import { cancelAnimationFrame, clearTimeout, requestAnimationFrame, setTimeout, wake } from './tasks';
import { nodeOf, numberOf } from './tree';
import type { Element } from './element';
import type { HTMLInputElement } from './elements';

/** How far a finger moves before it scrolls, in CSS pixels. */
const SLOP = 8;
const SHOW_PRESS_MS = 100;
const TO_TOP_MS = 300;
/** What the first finger's `pointerId` is, after the mouse's. */
const FIRST_FINGER = 2;

type Axis = 'x' | 'y';
type Pans = [x: boolean, y: boolean];

interface Pointer {
  pointerId: number;
  kind: string;
  isPrimary: boolean;
  x: number;
  y: number;
  buttons: number;
  /** The one that changed, as `MouseEvent.button` has it, else -1. */
  button: number;
  over: Element | null;
  pressed: Element | null;
  captured: Element | null;
  from: [number, number];
  canClick: boolean;
  canScroll: boolean;
  hasLeftSlop: boolean;
  /** Whether the press gets mouse events too, which a prevented `pointerdown` takes away from a finger. */
  hasMouseEvents: boolean;
  scroller: Element | null;
  longPress: number;
  showPress: number;
  isPressShown: boolean;
  field: HTMLInputElement | null;
  wasFocused: boolean;
}

const pointers = new Map<number, Pointer>();
/** The frame of a glide to the page's top. */
let glide = 0;

const root = () => document.documentElement as unknown as Element;
const isTouch = (p: Pointer) => p.kind === 'touch';
/** The number the host knows a finger by. */
const touchOf = (p: Pointer) => p.pointerId - FIRST_FINGER;

function place(x: number, y: number) {
  const page = root();
  return { clientX: x, clientY: y, pageX: x + page.scrollLeft, pageY: y + page.scrollTop, screenX: x, screenY: y, view: globalThis, composed: true };
}

const at = (p: Pointer) => place(p.x, p.y);
const styleOf = (element: Element, property: string) => host.computedStyle(numberOf(element), property);

const STILL = new Set(['pointerenter', 'pointerleave', 'mouseenter', 'mouseleave']);
const UNCANCELABLE = new Set([...STILL, 'pointercancel', 'gotpointercapture', 'lostpointercapture']);

function pointerEvent(type: string, p: Pointer, more: object = {}) {
  return new PointerEvent(type, {
    ...at(p),
    pointerId: p.pointerId,
    pointerType: p.kind,
    isPrimary: p.isPrimary,
    pressure: p.buttons ? 0.5 : 0,
    button: p.button,
    buttons: p.buttons,
    bubbles: !STILL.has(type),
    cancelable: !UNCANCELABLE.has(type),
    ...more,
  });
}

function mouseEvent(type: string, p: Pointer, more: object = {}) {
  const button = Math.max(0, p.button);
  return new MouseEvent(type, { ...at(p), button, buttons: p.buttons, detail: 1, bubbles: !STILL.has(type), cancelable: !STILL.has(type), ...more });
}

function touchEvent(type: string, p: Pointer, cancelable = true) {
  const own = new Touch({ identifier: p.pointerId, target: p.pressed, ...at(p) });
  const active = [...pointers.values()].filter((other) => isTouch(other) && other.pressed && other !== p);
  const touches = active.map((other) => new Touch({ identifier: other.pointerId, target: other.pressed, ...at(other) }));
  if (type !== 'touchend' && type !== 'touchcancel') touches.push(own);
  const targetTouches = touches.filter((touch) => touch.target === p.pressed);
  return new TouchEvent(type, { touches, targetTouches, changedTouches: [own], view: globalThis, bubbles: true, cancelable, composed: true });
}

function fire(target: Element, event: Event): boolean {
  event.isTrusted = true;
  return target.dispatchEvent(event);
}

function ancestors(element: Element | null): Element[] {
  const all: Element[] = [];
  for (let at = element; at; at = at.parentElement) all.push(at);
  return all;
}

function shared(a: Element | null, b: Element | null): Element | null {
  const ofA = new Set(ancestors(a));
  return ancestors(b).find((at) => ofA.has(at)) ?? null;
}

function moveOver(p: Pointer, next: Element | null, withMouse: boolean) {
  const last = p.over;
  if (last === next) return;
  p.over = next;
  cross(p, last, next, true, withMouse);
}

let tapped: Element | null = null;

function cross(p: Pointer, last: Element | null, next: Element | null, withPointer: boolean, withMouse: boolean) {
  const common = shared(last, next);
  const below = (from: Element | null) => ancestors(from).slice(0, common ? ancestors(from).indexOf(common) : undefined);
  const tell = (at: Element, kind: string, related: Element | null) => {
    if (withPointer) fire(at, pointerEvent(`pointer${kind}`, p, { relatedTarget: related }));
    if (withMouse) fire(at, mouseEvent(`mouse${kind}`, p, { relatedTarget: related }));
  };
  if (last?.isConnected) {
    tell(last, 'out', next);
    for (const left of below(last)) tell(left, 'leave', next);
  }
  if (!next) return;
  tell(next, 'over', last);
  for (const entered of below(next).reverse()) tell(entered, 'enter', last);
}

const FOCUSABLE = 'a[href], area[href], button, input, select, textarea, summary, [tabindex], [contenteditable]';

function focusFor(target: Element) {
  const focusable = target.closest(FOCUSABLE) as (Element & { focus(o?: object): void }) | null;
  if (focusable) focusable.focus({ preventScroll: true });
  else (document.activeElement as Element & { blur?(): void }).blur?.();
}

function click(target: Element, p: Pointer) {
  if ((target as { disabled?: boolean }).disabled) return;
  if (fire(target, mouseEvent('click', p, { button: 0, buttons: 0 }))) target.ownerDocument!.activate(target);
}

function stopGlide() {
  cancelAnimationFrame(glide);
  glide = 0;
}

function press(p: Pointer, target: Element) {
  stopGlide();
  p.pressed = target;
  p.field = fieldAt(target);
  p.wasFocused = !!p.field && document.activeElement === p.field;
  hideMenu();
  p.from = [p.x, p.y];
  // A finger that stops a fling does nothing else.
  p.canClick = !isTouch(p) || !host.hasStoppedFling(touchOf(p));
  p.isPrimary = !isTouch(p) || ![...pointers.values()].some((other) => other !== p && isTouch(other) && other.pressed);
  p.canScroll = isTouch(p) && p.isPrimary;
  p.hasLeftSlop = false;
  p.scroller = null;
  moveOver(p, target, !isTouch(p));
  p.hasMouseEvents = fire(target, pointerEvent('pointerdown', p));
  if (isTouch(p)) {
    if (!fire(target, touchEvent('touchstart', p))) p.canClick = p.canScroll = false;
    if (!p.canScroll) host.releaseScroll(touchOf(p));
    p.longPress = setTimeout(() => longPress(p), LONG_PRESS_MS);
    if (p.canClick && p.isPrimary) p.showPress = setTimeout(() => showPress(p), SHOW_PRESS_MS);
  } else if (p.hasMouseEvents && fire(target, mouseEvent('mousedown', p))) {
    noteTap();
    focusFor(target);
    if (p.field && document.activeElement === p.field) tapField(p.field, p.x, p.y, p.wasFocused, false);
  }
}

function longPress(p: Pointer) {
  if (!p.pressed || p.scroller || !p.canClick) return;
  p.canClick = false;
  if (fire(p.pressed, mouseEvent('contextmenu', p, { button: 0 })) && p.field) holdField(p.field, p.x, p.y);
}

/** What a finger rests on or taps, and not what it scrolls over, gets `:active` and `:hover`. */
function showPress(p: Pointer) {
  host.pressAt(p.x, p.y);
  p.isPressShown = true;
}

function endPress(p: Pointer) {
  clearTimeout(p.showPress);
  if (p.isPressShown) host.unpress();
  p.isPressShown = false;
}

function move(p: Pointer, target: Element) {
  if (!isTouch(p)) {
    moveOver(p, target, true);
    fire(target, pointerEvent('pointermove', p));
    fire(target, mouseEvent('mousemove', p));
    if (p.field && p.pressed && p.buttons & 1) dragField(p.field, p.x, p.y);
    return;
  }
  const pressed = p.pressed;
  if (!pressed) return;
  if (p.scroller) {
    fire(pressed, touchEvent('touchmove', p, false));
    return;
  }
  fire(p.captured ?? pressed, pointerEvent('pointermove', p));
  if (!p.hasLeftSlop && Math.hypot(p.x - p.from[0], p.y - p.from[1]) > SLOP) {
    p.hasLeftSlop = true;
    p.canClick = false;
    clearTimeout(p.longPress);
    endPress(p);
  }
  if (!p.hasLeftSlop && p.canScroll) return;
  if (!fire(pressed, touchEvent('touchmove', p))) p.canScroll = false;
  if (p.canScroll && !p.captured) startScroll(p, pressed);
  if (!p.scroller) host.releaseScroll(touchOf(p));
}

function startScroll(p: Pointer, pressed: Element) {
  const [dx, dy] = [p.x - p.from[0], p.y - p.from[1]];
  const [panX, panY] = pansOf(pressed);
  if (Math.abs(dx) > Math.abs(dy) ? !panX : !panY) return;
  const scroller = scrollerOf(pressed, -dx, -dy);
  if (!scroller) return;
  p.scroller = scroller;
  host.grabScroll(touchOf(p), numberOf(scroller), panX && movesAlong(scroller, 'x'), panY && movesAlong(scroller, 'y'), p.x, p.y);
  fire(pressed, pointerEvent('pointercancel', p));
  moveOver(p, null, false);
}

function scrollerOf(from: Element, dx: number, dy: number): Element | null {
  // Only the way it mostly goes, or a row that scrolls across would take drags down the page.
  const [axis, by] = Math.abs(dx) > Math.abs(dy) ? (['x', dx] as const) : (['y', dy] as const);
  for (let at: Element | null = from; at && at !== root() && at.localName !== 'body'; at = at.parentElement) {
    if (!scrollsAlong(at, axis)) continue;
    if (hasRoom(at, axis, by)) return at;
    if (overflows(at, axis) && styleOf(at, `overscroll-behavior-${axis}`) !== 'auto') return null;
  }
  return hasRoom(root(), axis, by) ? root() : null;
}

const scrollsAlong = (box: Element, axis: Axis) => /auto|scroll/.test(styleOf(box, `overflow-${axis}`));
const overflows = (box: Element, axis: Axis) => (axis === 'x' ? box.scrollWidth > box.clientWidth : box.scrollHeight > box.clientHeight);
const movesAlong = (box: Element, axis: Axis) => overflows(box, axis) && (box === root() || scrollsAlong(box, axis));

function hasRoom(box: Element, axis: Axis, by: number): boolean {
  if (!by || !overflows(box, axis)) return false;
  const [position, min, size, view] =
    axis === 'x'
      ? [box.scrollLeft, metricOf(box, Metric.ScrollLeftMin), box.scrollWidth, box.clientWidth]
      : [box.scrollTop, metricOf(box, Metric.ScrollTopMin), box.scrollHeight, box.clientHeight];
  return by > 0 ? position < min + size - view - 1 : position > min;
}

function pansOf(from: Element): Pans {
  const pans: Pans = [true, true];
  for (let at: Element | null = from; at; at = at.parentElement) {
    const action = styleOf(at, 'touch-action');
    if (action !== 'auto' && action !== 'manipulation') {
      const words = action.split(' ');
      pans[0] &&= words.includes('pan-x');
      pans[1] &&= words.includes('pan-y');
    }
    if (scrollsAlong(at, 'x') || scrollsAlong(at, 'y')) break;
  }
  return pans;
}

function lift(p: Pointer, target: Element) {
  clearTimeout(p.longPress);
  const pressed = p.pressed;
  p.pressed = null;
  if (isTouch(p)) {
    pointers.delete(p.pointerId);
    host.forgetTouch(touchOf(p));
    if (!pressed) return;
    if (p.scroller) {
      fire(pressed, touchEvent('touchend', p, false));
      return;
    }
    fire(p.captured ?? pressed, pointerEvent('pointerup', p));
    const isTap = fire(pressed, touchEvent('touchend', p)) && p.canClick && p.isPrimary;
    moveOver(p, null, false);
    endCapture(p);
    if (isTap) showPress(p);
    endPress(p);
    if (!isTap) return;
    noteTap();
    if (tapped !== pressed) cross(p, tapped, pressed, false, true);
    tapped = pressed;
    if (p.hasMouseEvents) {
      fire(pressed, mouseEvent('mousemove', p));
      const pressing = { button: 0, buttons: 1 };
      if (fire(pressed, mouseEvent('mousedown', p, pressing))) focusFor(pressed);
      fire(pressed, mouseEvent('mouseup', p, { button: 0, buttons: 0 }));
    }
    click(pressed, p);
    if (p.field && document.activeElement === p.field) tapField(p.field, p.x, p.y, p.wasFocused, true);
    return;
  }
  fire(target, pointerEvent('pointerup', p));
  fire(target, mouseEvent('mouseup', p));
  endCapture(p);
  if (!pressed) return;
  if (p.button === 2) fire(target, mouseEvent('contextmenu', p));
  else if (p.button === 0 && p.canClick) {
    const clicked = shared(pressed, target);
    if (clicked) click(clicked, p);
  }
}

function end(p: Pointer, isCancelled: boolean) {
  clearTimeout(p.longPress);
  endPress(p);
  if (isCancelled && p.pressed) {
    fire(p.captured ?? p.pressed, pointerEvent('pointercancel', p));
    if (isTouch(p)) fire(p.pressed, touchEvent('touchcancel', p, false));
  }
  p.pressed = null;
  moveOver(p, null, !isTouch(p));
  endCapture(p);
  pointers.delete(p.pointerId);
  if (isTouch(p)) host.forgetTouch(touchOf(p));
}

function endCapture(p: Pointer) {
  const captured = p.captured;
  if (!captured) return;
  p.captured = null;
  if (captured.isConnected) fire(captured, pointerEvent('lostpointercapture', p));
}

function pointerOf(pointerId: number, kind: string): Pointer {
  const known = pointers.get(pointerId);
  if (known) return known;
  const p: Pointer = {
    pointerId,
    kind,
    isPrimary: true,
    x: 0,
    y: 0,
    buttons: 0,
    button: -1,
    over: null,
    pressed: null,
    captured: null,
    from: [0, 0],
    canClick: false,
    canScroll: false,
    hasLeftSlop: false,
    hasMouseEvents: true,
    scroller: null,
    longPress: 0,
    showPress: 0,
    isPressShown: false,
    field: null,
    wasFocused: false,
  };
  pointers.set(pointerId, p);
  return p;
}

/** By `PointerEvent.buttons`, what `MouseEvent.button` calls each. */
const BUTTONS: Record<number, number> = { 1: 0, 2: 2, 4: 1 };

export function capture(element: Element, pointerId: number) {
  const p = pointers.get(pointerId);
  if (!p?.pressed || p.captured === element) return;
  endCapture(p);
  p.captured = element;
  fire(element, pointerEvent('gotpointercapture', p));
}

export function release(element: Element, pointerId: number) {
  const p = pointers.get(pointerId);
  if (p?.captured === element) endCapture(p);
}

export const hasCapture = (element: Element, pointerId: number) => pointers.get(pointerId)?.captured === element;

export function glideToTop(): void {
  stopGlide();
  host.stopFling();
  const page = root();
  const from = page.scrollTop;
  let began = -1;
  const step = (now: number) => {
    if (began < 0) began = now;
    const part = Math.min(1, (now - began) / TO_TOP_MS);
    page.scrollTop = from * (1 - part) ** 3;
    glide = part < 1 ? requestAnimationFrame(step) : 0;
  };
  glide = requestAnimationFrame(step);
}

expose({
  hostPointer(id: number, kind: string, phase: string, x: number, y: number, buttons: number, node: number) {
    const p = pointerOf(kind === 'mouse' ? 1 : id + FIRST_FINGER, kind);
    const changed = p.buttons ^ buttons;
    p.button = phase === 'down' || phase === 'up' ? (BUTTONS[changed] ?? 0) : -1;
    [p.x, p.y, p.buttons] = [x, y, buttons];
    const hit = (nodeOf(node) as Element | null) ?? root();
    const target = p.captured?.isConnected ? p.captured : hit;
    if (phase === 'down') press(p, target);
    else if (phase === 'move') move(p, target);
    else if (phase === 'up') lift(p, target);
    else end(p, phase === 'cancel');
    wake();
  },

  hostWheel(x: number, y: number, dx: number, dy: number, node: number) {
    const target = (nodeOf(node) as Element | null) ?? root();
    const event = new WheelEvent('wheel', { ...place(x, y), deltaX: dx, deltaY: dy, bubbles: true, cancelable: true });
    if (fire(target, event)) {
      stopGlide();
      host.stopFling();
      const scroller = scrollerOf(target, dx, dy);
      if (scroller) scroller.scrollBy(movesAlong(scroller, 'x') ? dx : 0, movesAlong(scroller, 'y') ? dy : 0);
    }
    wake();
  },
});
