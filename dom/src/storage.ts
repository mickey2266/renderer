import { expose } from './host';
import { setTimeout } from './tasks';

/** Writes are gathered for this long, as each writes everything. */
const SAVE_MS = 500;

/** The Storage inside each proxy, for its methods called on the proxy. */
const inside = new WeakMap<object, Storage>();

export class Storage {
  readonly #items: Map<string, string>;
  readonly #changed: () => void;
  constructor(items: Iterable<[string, string]>, changed: () => void = () => undefined) {
    this.#items = new Map(items);
    this.#changed = changed;
  }
  get length() {
    return Storage.of(this).#items.size;
  }
  key(index: number) {
    return [...Storage.of(this).#items.keys()][index] ?? null;
  }
  getItem(key: unknown) {
    return Storage.of(this).#items.get(String(key)) ?? null;
  }
  setItem(key: unknown, value: unknown) {
    Storage.of(this).#items.set(String(key), String(value));
    Storage.of(this).#changed();
  }
  removeItem(key: unknown) {
    if (Storage.of(this).#items.delete(String(key))) Storage.of(this).#changed();
  }
  clear() {
    Storage.of(this).#items.clear();
    Storage.of(this).#changed();
  }
  entries() {
    return [...Storage.of(this).#items];
  }
  /** Itself, or the one inside a proxy its methods are called on. */
  static of(storage: Storage): Storage {
    return inside.get(storage) ?? storage;
  }
}

/** Items can be read and written as properties too. */
const AS_PROPERTIES: ProxyHandler<Storage> = {
  get(storage, name, proxy) {
    if (typeof name === 'symbol') return undefined;
    if (!(name in storage)) return storage.getItem(name) ?? undefined;
    // `this` in its methods is the proxy, as `localStorage` is in a browser, and the Storage is found from it.
    const own: unknown = Reflect.get(storage, name, storage);
    return typeof own === 'function' ? own.bind(proxy) : own;
  },
  set(storage, name, value) {
    storage.setItem(name, value);
    return true;
  },
  has: (storage, name) => name in storage || storage.getItem(name) !== null,
  deleteProperty(storage, name) {
    storage.removeItem(name);
    return true;
  },
  ownKeys: (storage) => storage.entries().map(([key]) => key),
  getOwnPropertyDescriptor(storage, name) {
    const value = storage.getItem(name);
    return value === null ? undefined : { value, configurable: true, enumerable: true, writable: true };
  },
};
function create(items: [string, string][], changed?: () => void): Storage {
  const storage = new Storage(items, changed);
  const proxy = new Proxy(storage, AS_PROPERTIES);
  inside.set(proxy, storage);
  return proxy;
}

let isSaving = false;

function saved(): [string, string][] {
  try {
    return JSON.parse(host.storage() || '[]') as [string, string][];
  } catch {
    return [];
  }
}

function save() {
  if (isSaving) host.setStorage(JSON.stringify(localStorage.entries()));
  isSaving = false;
}

export const localStorage: Storage = create(saved(), () => {
  if (!isSaving) setTimeout(save, SAVE_MS);
  isSaving = true;
});
export const sessionStorage = create([]);

expose({ hostStop: save });
