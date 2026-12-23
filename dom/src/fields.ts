// A field's text and selection live in its editor in the renderer, which the element's value follows.
import { document } from './document';
import { ClipboardEvent, CompositionEvent, Event, InputEvent, KeyboardEvent } from './events';
import { DOMException } from './exceptions';
import { expose } from './host';
import { wake } from './tasks';
import { nodeOf } from './tree';
import type { Element } from './element';
import type { HTMLInputElement } from './elements';

/** As `Key::modifiers` in `crates/browser/src/lib.rs` has them. */
export const SHIFT = 1;
export const CONTROL = 2;
export const ALT = 4;
export const META = 8;

const NOT_TYPED = /^(checkbox|radio|range|button|submit|reset|color|file|hidden|image)$/;

export function isField(element: unknown): element is HTMLInputElement {
  const field = element as HTMLInputElement | null;
  return /^(input|textarea)$/.test(field?.localName ?? '') && !NOT_TYPED.test(field!.type);
}

/** Past React's own setter, as it takes a value for typed only when it didn't set it. */
function setValue(field: HTMLInputElement, value: string) {
  for (let at = Object.getPrototypeOf(field); at; at = Object.getPrototypeOf(at)) {
    const own = Object.getOwnPropertyDescriptor(at, 'value');
    if (own?.set) return own.set.call(field, value);
  }
}

export function fieldAt(target: Element | null): HTMLInputElement | null {
  const field = target?.closest('input, textarea');
  return isField(field) ? field : null;
}

class ClipboardData {
  #data = new Map<string, string>();
  get types() {
    return [...this.#data.keys()];
  }
  getData(type: string) {
    return this.#data.get(type === 'text' ? 'text/plain' : type) ?? '';
  }
  setData(type: string, value: unknown) {
    this.#data.set(type === 'text' ? 'text/plain' : type, String(value));
  }
  clearData(type?: string) {
    if (type) this.#data.delete(type);
    else this.#data.clear();
  }
}

interface State {
  value: string;
  anchor: number;
  focus: number;
  composing: [number, number] | null;
}

function stateOf(field: HTMLInputElement): State | null {
  const value = host.fieldState(field.number);
  if (value === undefined) return null;
  const [anchor, focus, start, end] = host.numbers;
  return { value, anchor, focus, composing: start < 0 ? null : [start, end] };
}

let appField: HTMLInputElement | null = null;
let keyboardField: HTMLInputElement | null = null;
let valueAtFocus = '';
let isComposing = false;
let showsMenu = false;
let tappedAt = -Infinity;
/** While Enter is handled, the field it focuses, which asks for the keyboard unless its handlers leave it read-only. */
let enter: { field?: HTMLInputElement } | null = null;
const pasteWaiters: ((text: string | undefined) => void)[] = [];

const isMultiline = (field: HTMLInputElement) => field.localName === 'textarea';
const isLocked = (field: HTMLInputElement) => field.readOnly || field.disabled;

function fire(target: Element, event: Event): boolean {
  event.isTrusted = true;
  return target.dispatchEvent(event);
}

function askKeyboard(field: HTMLInputElement) {
  keyboardField = field;
  host.keyboard(true);
}

function showMenu() {
  showsMenu = true;
  host.editMenu(true);
}

/** The system put its keyboard away by itself, so OK opens it again. */
export function keyboardClosed(): void {
  keyboardField = null;
}

export function showKeyboardField(): void {
  if (keyboardField && keyboardField === document.activeElement) keyboardField.scrollIntoView({ block: 'shown', inline: 'shown' });
}

export function hideMenu(): void {
  if (!showsMenu) return;
  showsMenu = false;
  host.editMenu(false);
}

function select(field: HTMLInputElement, op: string, a = 0, b = 0, text = '') {
  host.editField(field.number, op, a, b, text);
  wake();
}

function changed(field: HTMLInputElement, inputType: string, data: string | null) {
  const state = stateOf(field);
  if (state) setValue(field, state.value);
  fire(field, new InputEvent('input', { bubbles: true, composed: true, inputType, data, isComposing }));
}

function edit(field: HTMLInputElement, inputType: string, data: string | null, op: string, a = 0, b = 0, text = '') {
  hideMenu();
  if (isLocked(field)) return;
  if (!fire(field, new InputEvent('beforeinput', { bubbles: true, cancelable: true, composed: true, inputType, data }))) return;
  if (host.editField(field.number, op, a, b, text)) changed(field, inputType, data);
  wake();
}

function withinMaxLength(field: HTMLInputElement, text: string): string {
  const most = Number(field.getAttribute('maxlength') ?? NaN);
  const state = stateOf(field);
  if (!(most >= 0) || !state) return text;
  const room = most - (state.value.length - Math.abs(state.focus - state.anchor));
  return room > 0 ? text.slice(0, room) : '';
}

function insert(field: HTMLInputElement, text: string, inputType = 'insertText') {
  if (isComposing) return commit(field, text);
  if (!isMultiline(field)) text = text.replace(/[\r\n]+/g, '');
  text = withinMaxLength(field, text);
  if (text) edit(field, inputType, text, 'insert', 0, 0, text);
}

function compose(field: HTMLInputElement, text: string, caret: number) {
  if (isLocked(field)) return;
  hideMenu();
  if (!isComposing) {
    isComposing = true;
    fire(field, new CompositionEvent('compositionstart', { bubbles: true, composed: true, data: '' }));
  }
  fire(field, new CompositionEvent('compositionupdate', { bubbles: true, composed: true, data: text }));
  fire(field, new InputEvent('beforeinput', { bubbles: true, composed: true, inputType: 'insertCompositionText', data: text, isComposing }));
  if (host.editField(field.number, 'compose', caret, 0, text)) changed(field, 'insertCompositionText', text);
  if (!text) endComposition(field, '');
  wake();
}

function commit(field: HTMLInputElement, text: string) {
  fire(field, new CompositionEvent('compositionupdate', { bubbles: true, composed: true, data: text }));
  fire(field, new InputEvent('beforeinput', { bubbles: true, composed: true, inputType: 'insertCompositionText', data: text, isComposing }));
  if (host.editField(field.number, 'insert', 0, 0, text)) changed(field, 'insertCompositionText', text);
  endComposition(field, text);
  wake();
}

function endComposition(field: HTMLInputElement, data: string) {
  if (!isComposing) return;
  isComposing = false;
  fire(field, new CompositionEvent('compositionend', { bubbles: true, composed: true, data }));
}

function finishComposing(field: HTMLInputElement) {
  if (!isComposing) return;
  const state = stateOf(field);
  const composed = state?.composing ? state.value.slice(...state.composing) : '';
  select(field, 'endCompose');
  endComposition(field, composed);
}

function deleteAround(field: HTMLInputElement, before: number, after: number) {
  const state = stateOf(field);
  if (!state) return;
  const [start, end] = [Math.min(state.anchor, state.focus), Math.max(state.anchor, state.focus)];
  [before, after] = [Math.min(before, start), Math.min(after, state.value.length - end)];
  if (after > 0) {
    select(field, 'select', end, end + after);
    edit(field, 'deleteContentForward', null, 'delete', 1);
  }
  if (before > 0) {
    select(field, 'select', start - before, start);
    edit(field, 'deleteContentBackward', null, 'delete', 0);
  }
  select(field, 'select', state.anchor - before, state.focus - before);
}

function replace(field: HTMLInputElement, start: number, end: number, text: string) {
  select(field, 'select', start, end);
  edit(field, 'insertReplacementText', text, 'insert', 0, 0, text);
}

function setText(field: HTMLInputElement, text: string) {
  if (stateOf(field)?.value === text) return;
  select(field, 'selectAll');
  edit(field, 'insertReplacementText', text, 'insert', 0, 0, text);
}

function copy(field: HTMLInputElement, isCut: boolean) {
  const data = new ClipboardData();
  const kind = isCut ? 'cut' : 'copy';
  const isLeft = fire(field, new ClipboardEvent(kind, { bubbles: true, cancelable: true, composed: true, clipboardData: data }));
  const text = isLeft ? host.selectedText(field.number) : data.getData('text/plain');
  if (text) host.copy(text);
  if (isCut && isLeft && text) edit(field, 'deleteByCut', null, 'delete', 0);
}

function paste(field: HTMLInputElement, text: string) {
  const data = new ClipboardData();
  data.setData('text/plain', text);
  if (fire(field, new ClipboardEvent('paste', { bubbles: true, cancelable: true, composed: true, clipboardData: data }))) insert(field, text, 'insertFromPaste');
}

function askToPaste(field: HTMLInputElement) {
  if (!host.paste()) return;
  pasteWaiters.push((text) => {
    if (text && document.activeElement === field) paste(field, text);
  });
}

function act(field: HTMLInputElement) {
  const about = { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, view: globalThis, bubbles: true, cancelable: true, composed: true };
  if (fire(field, new KeyboardEvent('keydown', about))) submit(field);
  fire(field, new KeyboardEvent('keyup', about));
}

/** The first field a form can't be sent without that is still empty, which a browser focuses instead. */
function missingIn(form: Element | null): HTMLInputElement | undefined {
  if (!form || form.hasAttribute('novalidate')) return;
  const fields = [...form.querySelectorAll('input, textarea')].filter(isField) as HTMLInputElement[];
  return fields.find((other) => other.hasAttribute('required') && !isLocked(other) && !other.value);
}

function submit(field: HTMLInputElement) {
  finishComposing(field);
  const missing = missingIn(field.form);
  if (missing) missing.focus();
  else (field.form as { requestSubmit?(): void } | null)?.requestSubmit?.();
  keyboardField = null;
  host.keyboard(false);
}

export function fieldKey(field: HTMLInputElement, key: string, repeats: number, modifiers: number): void {
  const shift = modifiers & SHIFT ? 1 : 0;
  const byWord = !!(modifiers & (CONTROL | ALT));
  if (modifiers & (CONTROL | META) && key.length === 1) {
    const commands: Record<string, () => void> = {
      a: () => select(field, 'selectAll'),
      c: () => copy(field, false),
      x: () => copy(field, true),
      v: () => askToPaste(field),
    };
    return commands[key.toLowerCase()]?.();
  }
  const move = (to: string) => select(field, 'move', shift, 0, to);
  switch (key) {
    case 'Backspace':
      return edit(field, byWord ? 'deleteWordBackward' : 'deleteContentBackward', null, 'delete', 0, +byWord);
    case 'Delete':
      return edit(field, byWord ? 'deleteWordForward' : 'deleteContentForward', null, 'delete', 1, +byWord);
    case 'ArrowLeft':
      return move(byWord ? 'wordLeft' : 'left');
    case 'ArrowRight':
      return move(byWord ? 'wordRight' : 'right');
    case 'ArrowUp':
    case 'ArrowDown':
      return isMultiline(field) ? move(key === 'ArrowUp' ? 'up' : 'down') : undefined;
    case 'Home':
      return move(modifiers & (CONTROL | META) ? 'start' : 'lineStart');
    case 'End':
      return move(modifiers & (CONTROL | META) ? 'end' : 'lineEnd');
    case 'Enter':
      // A remote's OK opens the keyboard; Enter only submits once typing.
      if (repeats) return;
      if (field !== keyboardField) return askKeyboard(field);
      return isMultiline(field) ? insert(field, '\n', 'insertLineBreak') : submit(field);
  }
  if ([...key].length === 1) insert(field, key);
}

export function enterPressed(): void {
  enter = {};
}

export function enterHandled(): void {
  const field = enter?.field;
  enter = null;
  if (field && field === document.activeElement && !isLocked(field)) askKeyboard(field);
}

export function noteTap(): void {
  tappedAt = host.now();
}

let lastTap = { at: -Infinity, x: 0, y: 0 };

export function tapField(field: HTMLInputElement, x: number, y: number, wasFocused: boolean, isTouch: boolean): void {
  const now = host.now();
  const isDouble = now - lastTap.at < 400 && Math.hypot(x - lastTap.x, y - lastTap.y) < 16;
  lastTap = { at: now, x, y };
  const before = stateOf(field);
  select(field, 'point', x, y, isDouble ? 'word' : 'caret');
  askKeyboard(field);
  if (!isTouch) return;
  const after = stateOf(field);
  const onCaret = wasFocused && before?.anchor === before?.focus && after?.focus === before?.focus;
  if (!showsMenu && (isDouble || onCaret)) showMenu();
  else hideMenu();
}

export function holdField(field: HTMLInputElement, x: number, y: number): void {
  if (document.activeElement !== field) field.focus({ preventScroll: true });
  select(field, 'point', x, y, 'word');
  askKeyboard(field);
  showMenu();
}

export function dragField(field: HTMLInputElement, x: number, y: number): void {
  select(field, 'point', x, y, 'extend');
}

function focused(field: HTMLInputElement) {
  appField = field;
  valueAtFocus = field.value;
  isComposing = false;
  const others = field.form ? [...field.form.querySelectorAll('input, textarea')].filter((other) => isField(other) && other !== field) : [];
  const attribute = (element: Element, name: string) => element.getAttribute(name) ?? '';
  const lines = (others as HTMLInputElement[]).map((o) => `${o.number}\t${o.type}\t${attribute(o, 'autocomplete')}`);
  const about = [field.type, field.inputMode, ...['autocomplete', 'enterkeyhint', 'autocapitalize'].map((name) => attribute(field, name))];
  host.focusField(field.number, about.join('\t'), lines.join('\n'));
  if (host.now() - tappedAt < 1000) askKeyboard(field);
}

/** Not at load: the pointer code loads this module before the document exists. */
export function watchFields(): void {
  document.addEventListener('focusin', ({ target }: Event) => {
    if (!isField(target)) return;
    if (enter) enter.field = target;
    focused(target);
  }, true);
  document.addEventListener('focusout', ({ target }: Event) => {
    if (!isField(target) || target !== appField) return;
    finishComposing(target);
    hideMenu();
    if (target.value !== valueAtFocus) fire(target, new Event('change', { bubbles: true }));
  }, true);
}

/** Tells the app once its field isn't the focused one any more, which an event doesn't always say. */
export function checkField(): void {
  if (!appField || document.activeElement === appField) return;
  appField = keyboardField = null;
  hideMenu();
  host.focusField(0, '', '');
}

export const clipboard = {
  writeText(text: unknown): Promise<void> {
    return host.copy(String(text)) ? Promise.resolve() : Promise.reject(new DOMException('There is no clipboard', 'NotAllowedError'));
  },
  readText(): Promise<string> {
    if (!host.paste()) return Promise.reject(new DOMException('There is no clipboard', 'NotAllowedError'));
    return new Promise((resolve) => pasteWaiters.push((text) => resolve(text ?? '')));
  },
};

expose({
  hostEdit(name: string, a: number, b: number, text: string) {
    const field = appField;
    if (!field || document.activeElement !== field) return;
    switch (name) {
      case 'insert':
        return text === '\n' && !isMultiline(field) ? act(field) : insert(field, text);
      case 'compose':
        return compose(field, text, a);
      case 'endCompose':
        return finishComposing(field);
      case 'deleteAround':
        return deleteAround(field, a, b);
      case 'select':
        return select(field, 'select', a, b);
      case 'replace':
        return replace(field, a, b, text);
      case 'setText':
        return setText(field, text);
      case 'copy':
        return copy(field, false);
      case 'cut':
        return copy(field, true);
      case 'paste':
        return paste(field, text);
      case 'selectAll':
        select(field, 'selectAll');
        return showMenu();
      case 'action':
        return act(field);
    }
  },

  hostPasted(text?: string) {
    for (const answer of pasteWaiters.splice(0)) answer(text);
  },

  hostFill(...pairs: (number | string)[]) {
    for (let i = 0; i + 1 < pairs.length; i += 2) {
      const field = nodeOf(pairs[i] as number);
      if (!isField(field) || isLocked(field)) continue;
      setValue(field, pairs[i + 1] as string);
      fire(field, new InputEvent('input', { bubbles: true, composed: true, inputType: 'insertReplacementText', data: pairs[i + 1] }));
      fire(field, new Event('change', { bubbles: true }));
    }
    wake();
  },
});
