import { Blob, bytesOf, dataOf } from './data';
import { Event, EventTarget } from './events';
import { DOMException } from './exceptions';
import { expose } from './host';
import { location } from './location';
import { loadPicture, type Picture } from './pictures';
import { isInApp, pathInApp } from './scripts';
import { setTimeout } from './tasks';
import { URL, URLSearchParams, blobOf } from './url';

export class AbortSignal extends EventTarget {
  aborted = false;
  reason: unknown = undefined;
  onabort: unknown = null;
  stop(reason: unknown = new DOMException('signal is aborted without reason', 'AbortError')) {
    if (this.aborted) return;
    this.aborted = true;
    this.reason = reason;
    this.dispatchEvent(new Event('abort'));
  }
  throwIfAborted() {
    if (this.aborted) throw this.reason;
  }
  static abort(reason?: unknown) {
    const signal = new AbortSignal();
    signal.stop(reason);
    return signal;
  }
  static timeout(ms: number) {
    const signal = new AbortSignal();
    setTimeout(() => signal.stop(new DOMException('signal timed out', 'TimeoutError')), ms);
    return signal;
  }
  static any(signals: Iterable<AbortSignal>) {
    const signal = new AbortSignal();
    for (const one of signals) {
      if (one.aborted) signal.stop(one.reason);
      else one.addEventListener('abort', () => signal.stop(one.reason), { once: true });
    }
    return signal;
  }
}

export class AbortController {
  readonly signal = new AbortSignal();
  abort(reason?: unknown) {
    this.signal.stop(reason);
  }
}

type HeaderInit = Headers | Iterable<readonly [string, unknown]> | Record<string, unknown>;

export class Headers {
  readonly #map = new Map<string, string>();
  constructor(from?: HeaderInit | null) {
    if (!from) return;
    const pairs = Symbol.iterator in from ? (from as Iterable<readonly [string, unknown]>) : Object.entries(from);
    for (const [name, value] of pairs) this.append(name, value);
  }
  append(name: string, value: unknown) {
    const last = this.get(name);
    this.set(name, last === null ? value : `${last}, ${value}`);
  }
  set(name: string, value: unknown) {
    this.#map.set(String(name).toLowerCase(), String(value));
  }
  get(name: string) {
    return this.#map.get(String(name).toLowerCase()) ?? null;
  }
  has(name: string) {
    return this.#map.has(String(name).toLowerCase());
  }
  delete(name: string) {
    this.#map.delete(String(name).toLowerCase());
  }
  forEach(f: (value: string, name: string, headers: Headers) => void) {
    this.#map.forEach((value, name) => f(value, name, this));
  }
  entries() {
    return this.#map.entries();
  }
  keys() {
    return this.#map.keys();
  }
  values() {
    return this.#map.values();
  }
  [Symbol.iterator]() {
    return this.#map.entries();
  }
}

type Body = string | URLSearchParams | Blob | ArrayBuffer | ArrayBufferView | null | undefined;

function encodeBody(body: Body): Uint8Array {
  if (body instanceof Blob) return body.bytes;
  return typeof body === 'string' || body instanceof URLSearchParams ? host.encode(String(body)) : bytesOf(body);
}

interface ResponseInit {
  status?: number;
  statusText?: string;
  headers?: HeaderInit;
  url?: string;
  picture?: Picture | null;
}

export class Response {
  readonly status: number;
  readonly statusText: string;
  readonly headers: Headers;
  readonly url: string;
  readonly redirected = false;
  readonly type = 'basic';
  readonly bodyUsed = false;
  readonly body = null;
  readonly #bytes: Uint8Array;
  readonly #picture: Picture | null;
  constructor(body?: Body, init: ResponseInit = {}) {
    this.#bytes = encodeBody(body);
    this.#picture = init.picture ?? null;
    this.status = init.status ?? 200;
    this.statusText = init.statusText ?? '';
    this.headers = new Headers(init.headers);
    this.url = init.url ?? '';
  }
  get ok() {
    return this.status >= 200 && this.status < 300;
  }
  clone() {
    const { status, statusText, headers, url } = this;
    return new Response(this.#bytes, { status, statusText, headers, url, picture: this.#picture });
  }
  async text() {
    return host.decode(this.#bytes);
  }
  async json() {
    return JSON.parse(host.decode(this.#bytes)) as unknown;
  }
  async arrayBuffer() {
    return this.#bytes.slice().buffer;
  }
  async blob() {
    if (this.#picture) return Blob.ofPicture(this.#picture);
    return new Blob([this.#bytes], { type: this.headers.get('content-type') ?? '' });
  }
}

interface RequestInit {
  method?: string;
  headers?: HeaderInit;
  body?: Body;
  signal?: AbortSignal | null;
}

export class Request {
  readonly url: string;
  readonly method: string;
  readonly headers: Headers;
  readonly body: Body;
  readonly signal: AbortSignal | null;
  constructor(input: unknown, init: RequestInit = {}) {
    const from = input instanceof Request ? input : null;
    this.url = new URL(from?.url ?? input, location.href).href;
    this.method = (init.method ?? from?.method ?? 'GET').toUpperCase();
    this.headers = new Headers(init.headers ?? from?.headers);
    this.body = init.body ?? from?.body;
    this.signal = init.signal ?? from?.signal ?? null;
    const isText = typeof this.body === 'string';
    if (this.headers.has('content-type') || !(isText || this.body instanceof URLSearchParams)) return;
    this.headers.set('content-type', `${isText ? 'text/plain' : 'application/x-www-form-urlencoded'};charset=UTF-8`);
  }
}

interface Waiting {
  resolve(response: Response): void;
  reject(reason: unknown): void;
}
const waiting = new Map<number, Waiting>();
let lastId = 0;

export function fetch(input: unknown, init?: RequestInit): Promise<Response> {
  return new Promise((resolve, reject) => {
    const request = new Request(input, init);
    const { url, signal } = request;
    if (signal?.aborted) return reject(signal.reason);
    const blob = blobOf(url);
    if (blob) return resolve(new Response(blob, { headers: { 'content-type': blob.type }, picture: blob.picture }));
    if (url.startsWith('data:')) {
      const type = /^data:([^,]*?)(?:;base64)?,/is.exec(url)?.[1] || 'text/plain;charset=US-ASCII';
      try {
        const data = dataOf(url);
        if (data) return resolve(new Response(data.bytes, { headers: { 'content-type': type }, url }));
      } catch {}
      return reject(new TypeError('Failed to fetch: a data URL that cannot be read'));
    }
    if (isInApp(url)) {
      const file = host.read(pathInApp(url));
      return resolve(new Response(file, { status: file ? 200 : 404, url }));
    }
    const id = ++lastId;
    signal?.addEventListener('abort', () => {
      waiting.delete(id);
      reject(signal.reason);
    }, { once: true });
    if (request.headers.get('accept')?.startsWith('image/')) {
      void loadPicture(url).then((picture) => resolve(new Response(null, { status: picture ? 200 : 404, url, picture })));
      return;
    }
    waiting.set(id, { resolve, reject });
    const headers = [...request.headers].map(([name, value]) => `${name}: ${value}`).join('\n');
    host.fetch(id, request.method, url, headers, encodeBody(request.body));
  });
}

expose({
  /** A status of 0 is a failure, whose reason is in place of the address. */
  hostFetched(id: number, status: number, url: string, headers: string, body: Uint8Array) {
    const request = waiting.get(id);
    waiting.delete(id);
    if (!status) return request?.reject(new TypeError(`Failed to fetch: ${url}`));
    const pairs = headers.split('\n').filter(Boolean).map((line) => {
      const at = line.indexOf(': ');
      return [line.slice(0, at), line.slice(at + 2)] as const;
    });
    request?.resolve(new Response(body, { status, url, headers: pairs }));
  },
});
