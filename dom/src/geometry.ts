import { HEIGHT, WIDTH } from './host';
import { wake } from './tasks';
import { numberOf } from './tree';
import type { Element } from './element';

export class DOMRectReadOnly {
  constructor(
    public x = 0,
    public y = 0,
    public width = 0,
    public height = 0
  ) {}
  get left() {
    return Math.min(this.x, this.x + this.width);
  }
  get top() {
    return Math.min(this.y, this.y + this.height);
  }
  get right() {
    return Math.max(this.x, this.x + this.width);
  }
  get bottom() {
    return Math.max(this.y, this.y + this.height);
  }
  static fromRect(r?: Partial<DOMRectReadOnly>) {
    return new this(r?.x, r?.y, r?.width, r?.height);
  }
  toJSON() {
    const { x, y, width, height, left, top, right, bottom } = this;
    return { x, y, width, height, left, top, right, bottom };
  }
}
export class DOMRect extends DOMRectReadOnly {}

export function rectOf(element: Element): DOMRect {
  const node = numberOf(element);
  if (!node) return new DOMRect();
  host.rect(node);
  const [x, y, width, height] = host.numbers;
  return new DOMRect(x, y, width, height);
}

/** Places in what `host.metrics` answers. */
export const enum Metric {
  ScrollLeft,
  ScrollTop,
  ScrollWidth,
  ScrollHeight,
  ClientWidth,
  ClientHeight,
  OffsetLeft,
  OffsetTop,
  OffsetWidth,
  OffsetHeight,
  ScrollLeftMin,
  ScrollTopMin,
}

export function metricOf(element: Element, metric: Metric): number {
  const node = numberOf(element);
  if (!node) return 0;
  host.metrics(node);
  return host.numbers[metric];
}

const scrolled = new Set<Element>();

export function noteScrolled(element: Element): void {
  scrolled.add(element);
  wake();
}

/** Elements that scrolled since the last frame. */
export function takeScrolled(): Element[] {
  const all = [...scrolled];
  scrolled.clear();
  return all;
}

export function scrollTo(element: Element, x?: number, y?: number): void {
  const node = numberOf(element);
  if (!node) return;
  host.metrics(node);
  const [left, top] = host.numbers;
  host.scrollTo(node, x ?? left, y ?? top);
  host.metrics(node);
  if (host.numbers[0] === left && host.numbers[1] === top) return;
  host.placeScroll(node);
  noteScrolled(element);
}

export interface IntoViewOptions {
  block?: string;
  inline?: string;
}

type Span = [from: number, to: number];

/** 'shown' is the middle, unless some of it shows already. */
function shiftTo(where: string, part: Span, view: Span): number {
  const [start, end] = [part[0] - view[0], part[1] - view[1]];
  const isHidden = part[1] <= view[0] || part[0] >= view[1];
  if (where === 'start') return start;
  if (where === 'end') return end;
  if (where === 'center' || (where === 'shown' && isHidden)) return (start + end) / 2;
  const isInside = start >= 0 && end <= 0;
  const isAround = start <= 0 && end >= 0;
  if (isInside || isAround) return 0;
  return Math.abs(start) < Math.abs(end) ? start : end;
}

/** Scrolls every box around an element, from the innermost out. */
export function scrollIntoView(element: Element, options?: boolean | IntoViewOptions): void {
  const { block = 'start', inline = 'nearest' } = typeof options === 'object' ? options : { block: options === false ? 'end' : 'start' };
  for (let box = element.parentElement; box; box = box.parentElement) {
    const isPage = !box.parentElement;
    const overflow = isPage ? '' : host.computedStyle(numberOf(box), 'overflow-x') + host.computedStyle(numberOf(box), 'overflow-y');
    if (!isPage && /^(visible|clip)+$/.test(overflow)) continue;
    const view = isPage ? new DOMRect(0, 0, WIDTH, HEIGHT) : rectOf(box);
    const rect = rectOf(element);
    const x = shiftTo(inline, [rect.left, rect.right], [view.left, view.right]);
    const y = shiftTo(block, [rect.top, rect.bottom], [view.top, view.bottom]);
    if (x || y) scrollTo(box, metricOf(box, Metric.ScrollLeft) + x, metricOf(box, Metric.ScrollTop) + y);
  }
}

export interface ScrollOptions {
  left?: number;
  top?: number;
}
export const scrollArgs = (a?: number | ScrollOptions, b?: number): [number | undefined, number | undefined] => (typeof a === 'object' ? [a.left, a.top] : [a, b]);
