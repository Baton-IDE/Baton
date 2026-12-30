(function (__host, __bridge) {
  "use strict";

  // Capture primordials before any extension script runs.
  const Object_ = Object;
  const Array_ = Array;
  const Promise_ = Promise;
  const WeakMap_ = WeakMap;
  const Error_ = Error;
  const TypeError_ = TypeError;
  const RangeError_ = RangeError;
  const String_ = String;
  const Number_ = Number;
  const BigInt_ = BigInt;
  const Boolean_ = Boolean;
  const Math_ = Math;
  const JSON_ = JSON;
  const Reflect_ = Reflect;
  const Symbol_ = Symbol;
  const ArrayBuffer_ = ArrayBuffer;
  const Uint8Array_ = Uint8Array;
  const DataView_ = DataView;

  const defineProperty = Object_.defineProperty;
  const freeze = Object_.freeze;
  const getOwnPropertyDescriptor = Object_.getOwnPropertyDescriptor;
  const getPrototypeOf = Object_.getPrototypeOf;
  const objectKeys = Object_.keys;
  const objectCreate = Object_.create;
  const hasOwn = Object_.prototype.hasOwnProperty;
  const isArray = Array_.isArray;
  const isView = ArrayBuffer_.isView;
  const isFinite_ = Number_.isFinite;
  const isNaN_ = Number_.isNaN;
  const mathFloor = Math_.floor;
  const jsonStringify = JSON_.stringify;
  const jsonParse = JSON_.parse;
  const reflectApply = Reflect_.apply;
  const promiseResolve = Promise_.resolve;
  const promiseReject = Promise_.reject;
  const toWellFormed = String_.prototype.toWellFormed;

  // What Baton says, in the user's language.
  const texts = __host.texts;

  const symIterator = Symbol_.iterator;
  const symAsyncIterator = Symbol_.asyncIterator;
  const symToStringTag = Symbol_.toStringTag;

  const wmGet = WeakMap_.prototype.get;
  const wmSet = WeakMap_.prototype.set;
  const wmHas = WeakMap_.prototype.has;

  const arrPush = Array_.prototype.push;
  const arrSort = Array_.prototype.sort;
  const arrJoin = Array_.prototype.join;
  const arrShift = Array_.prototype.shift;

  const strToLowerCase = String_.prototype.toLowerCase;
  const strToUpperCase = String_.prototype.toUpperCase;
  const strSlice = String_.prototype.slice;
  const strCharCodeAt = String_.prototype.charCodeAt;

  const taProto = getPrototypeOf(Uint8Array_.prototype);
  const taBufferGet = getOwnPropertyDescriptor(taProto, "buffer").get;
  const taByteOffsetGet = getOwnPropertyDescriptor(taProto, "byteOffset").get;
  const taByteLengthGet = getOwnPropertyDescriptor(taProto, "byteLength").get;
  const taToStringTagGet = getOwnPropertyDescriptor(taProto, symToStringTag).get;
  const abByteLengthGet = getOwnPropertyDescriptor(ArrayBuffer_.prototype, "byteLength").get;
  const dvBufferGet = getOwnPropertyDescriptor(DataView_.prototype, "buffer").get;
  const dvByteOffsetGet = getOwnPropertyDescriptor(DataView_.prototype, "byteOffset").get;
  const dvByteLengthGet = getOwnPropertyDescriptor(DataView_.prototype, "byteLength").get;
  const iterProto = getPrototypeOf(getPrototypeOf([][symIterator]()));

  function hasKey(obj, key) {
    return reflectApply(hasOwn, obj, [key]);
  }
  function getSlot(wm, obj) {
    return reflectApply(wmGet, wm, [obj]);
  }
  function setSlot(wm, obj, val) {
    reflectApply(wmSet, wm, [obj, val]);
  }
  function hasSlot(wm, obj) {
    return reflectApply(wmHas, wm, [obj]);
  }
  function requireSlot(wm, obj, name) {
    const slot = getSlot(wm, obj);
    if (!slot) throw new TypeError_("Illegal invocation: expected " + name);
    return slot;
  }
  // What an argument that takes a string becomes; as everywhere, a symbol isn't one.
  function str(value) {
    if (typeof value === "symbol") throw new TypeError_("Cannot convert a Symbol value to a string");
    return String_(value);
  }
  // The same with lone surrogates as U+FFFD.
  function usv(value) {
    return reflectApply(toWellFormed, str(value), []);
  }
  // `slice` and `splice` ask the array for its constructor, which a script can change.
  function copyList(list) {
    const out = [];
    for (let i = 0; i < list.length; i++) reflectApply(arrPush, out, [list[i]]);
    return out;
  }
  function removeItem(list, item) {
    let kept = 0;
    let found = false;
    for (let i = 0; i < list.length; i++) {
      if (!found && list[i] === item) found = true;
      else list[kept++] = list[i];
    }
    list.length = kept;
  }

  // Lists of `[name, value]`, for `Headers` and `URLSearchParams`.
  function hasPair(list, name) {
    for (let i = 0; i < list.length; i++) {
      if (list[i][0] === name) return true;
    }
    return false;
  }
  function setPair(list, name, value) {
    let kept = 0;
    let found = false;
    for (let i = 0; i < list.length; i++) {
      const pair = list[i];
      if (pair[0] === name) {
        if (found) continue;
        found = true;
        pair[1] = value;
      }
      list[kept++] = pair;
    }
    list.length = kept;
    if (!found) reflectApply(arrPush, list, [[name, value]]);
  }
  // Without `value`, whatever the value is.
  function deletePairs(list, name, value) {
    let kept = 0;
    for (let i = 0; i < list.length; i++) {
      const pair = list[i];
      if (pair[0] !== name || (value !== undefined && pair[1] !== value)) list[kept++] = pair;
    }
    list.length = kept;
  }
  function comparePairs(a, b) {
    return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
  }

  function toLower(s) {
    return reflectApply(strToLowerCase, s, []);
  }
  function toUpper(s) {
    return reflectApply(strToUpperCase, s, []);
  }
  function isUint8Array(val) {
    if (typeof val !== "object" || val === null) return false;
    try {
      return reflectApply(taToStringTagGet, val, []) === "Uint8Array";
    } catch (_) {
      return false;
    }
  }
  function isArrayBuffer(val) {
    if (typeof val !== "object" || val === null) return false;
    try {
      reflectApply(abByteLengthGet, val, []);
      return true;
    } catch (_) {
      return false;
    }
  }
  function isDataView(val) {
    if (typeof val !== "object" || val === null) return false;
    try {
      reflectApply(dvByteLengthGet, val, []);
      return true;
    } catch (_) {
      return false;
    }
  }

  function viewToUint8(val) {
    if (isArrayBuffer(val)) {
      return new Uint8Array_(val);
    }
    if (isView(val)) {
      if (isDataView(val)) {
        const buf = reflectApply(dvBufferGet, val, []);
        const off = reflectApply(dvByteOffsetGet, val, []);
        const len = reflectApply(dvByteLengthGet, val, []);
        return new Uint8Array_(buf, off, len);
      }
      const buf = reflectApply(taBufferGet, val, []);
      const off = reflectApply(taByteOffsetGet, val, []);
      const len = reflectApply(taByteLengthGet, val, []);
      return new Uint8Array_(buf, off, len);
    }
    return null;
  }

  function makeIterator(nextFn) {
    const it = objectCreate(iterProto);
    it.next = nextFn;
    return it;
  }

  function iterableToArray(iterable) {
    const fn = iterable[symIterator];
    if (typeof fn !== "function") {
      throw new TypeError_("Value is not iterable");
    }
    const it = reflectApply(fn, iterable, []);
    const out = [];
    for (;;) {
      const step = it.next();
      if (step.done) break;
      reflectApply(arrPush, out, [step.value]);
    }
    return out;
  }

  // ---------- DOMException ----------

  const DOM_CODES = {
    IndexSizeError: 1,
    HierarchyRequestError: 3,
    WrongDocumentError: 4,
    InvalidCharacterError: 5,
    NoModificationAllowedError: 7,
    NotFoundError: 8,
    NotSupportedError: 9,
    InvalidStateError: 11,
    SyntaxError: 12,
    InvalidModificationError: 13,
    NamespaceError: 14,
    InvalidAccessError: 15,
    TypeMismatchError: 17,
    SecurityError: 18,
    NetworkError: 19,
    AbortError: 20,
    URLMismatchError: 21,
    QuotaExceededError: 22,
    TimeoutError: 23,
    InvalidNodeTypeError: 24,
    DataCloneError: 25,
  };

  class DOMException extends Error_ {
    constructor(message, name) {
      const msg = message === undefined ? "" : str(message);
      const errName = name === undefined ? "Error" : str(name);
      super(msg);
      defineProperty(this, "name", { value: errName, writable: true, enumerable: false, configurable: true });
      defineProperty(this, "message", { value: msg, writable: true, enumerable: false, configurable: true });
    }

    get code() {
      const name = this.name;
      return typeof name === "string" && hasKey(DOM_CODES, name) ? DOM_CODES[name] : 0;
    }
  }
  defineProperty(DOMException.prototype, symToStringTag, { value: "DOMException", configurable: true });

  // ---------- AbortSignal & AbortController ----------

  const SIGNAL_TOKEN = {};
  const signalState = new WeakMap_();
  const controllerState = new WeakMap_();

  function createSignal() {
    return new AbortSignal(SIGNAL_TOKEN);
  }

  function linkSignal(src) {
    const out = createSignal();
    const outSt = getSlot(signalState, out);
    const srcSt = getSlot(signalState, src);
    if (srcSt.aborted) {
      outSt.aborted = true;
      outSt.reason = srcSt.reason;
      return out;
    }
    reflectApply(arrPush, srcSt.dependents, [out]);
    reflectApply(arrPush, outSt.cleanups, [
      function () {
        removeItem(srcSt.dependents, out);
      },
    ]);
    return out;
  }

  // Lets go of the signals it follows.
  function unlinkSignal(st) {
    const cleanups = copyList(st.cleanups);
    st.cleanups.length = 0;
    for (let i = 0; i < cleanups.length; i++) cleanups[i]();
  }

  function addInternalAbort(signal, fn) {
    const st = getSlot(signalState, signal);
    if (!st || st.aborted) return function () {};
    reflectApply(arrPush, st.internal, [fn]);
    return function () {
      removeItem(st.internal, fn);
    };
  }

  function fireAbortEvent(signal, st) {
    const ev = {
      type: "abort",
      target: signal,
      currentTarget: signal,
      bubbles: false,
      cancelable: false,
      defaultPrevented: false,
    };
    const onabort = st.onabort;
    if (typeof onabort === "function") {
      try {
        reflectApply(onabort, signal, [ev]);
      } catch (err) {
        __bridge.reportError(err);
      }
    }
    const snapshot = copyList(st.listeners);
    st.listeners.length = 0;
    for (let i = 0; i < snapshot.length; i++) {
      const entry = snapshot[i];
      if (entry.removed) continue;
      if (entry.unsub) entry.unsub();
      try {
        if (typeof entry.fn === "function") {
          reflectApply(entry.fn, signal, [ev]);
        } else if (entry.fn && typeof entry.fn.handleEvent === "function") {
          reflectApply(entry.fn.handleEvent, entry.fn, [ev]);
        }
      } catch (err) {
        __bridge.reportError(err);
      }
    }
  }

  function triggerAbort(signal, reason) {
    const st = getSlot(signalState, signal);
    if (!st || st.aborted) return;

    const finalReason =
      reason === undefined ? new DOMException("This operation was aborted", "AbortError") : reason;

    // Collect this signal and all dependent AbortSignal.any children, marking all aborted first.
    const toDispatch = [];
    function mark(sig, sigSt) {
      if (sigSt.aborted) return;
      sigSt.aborted = true;
      sigSt.reason = finalReason;
      unlinkSignal(sigSt);
      reflectApply(arrPush, toDispatch, [sig, sigSt]);
      const deps = copyList(sigSt.dependents);
      sigSt.dependents.length = 0;
      for (let i = 0; i < deps.length; i++) {
        const dep = deps[i];
        const depSt = getSlot(signalState, dep);
        if (depSt) mark(dep, depSt);
      }
    }
    mark(signal, st);

    for (let i = 0; i < toDispatch.length; i += 2) {
      const sig = toDispatch[i];
      const sigSt = toDispatch[i + 1];
      const internals = copyList(sigSt.internal);
      sigSt.internal.length = 0;
      for (let j = 0; j < internals.length; j++) {
        try {
          internals[j](sig);
        } catch (err) {
          __bridge.reportError(err);
        }
      }
      fireAbortEvent(sig, sigSt);
    }
  }

  class AbortSignal {
    constructor(token) {
      if (token !== SIGNAL_TOKEN) {
        throw new TypeError_("Illegal constructor");
      }
      setSlot(signalState, this, {
        aborted: false,
        reason: undefined,
        onabort: null,
        listeners: [],
        internal: [],
        dependents: [],
        cleanups: [],
      });
    }

    get aborted() {
      return requireSlot(signalState, this, "AbortSignal").aborted;
    }

    get reason() {
      return requireSlot(signalState, this, "AbortSignal").reason;
    }

    get onabort() {
      return requireSlot(signalState, this, "AbortSignal").onabort;
    }

    set onabort(fn) {
      const st = requireSlot(signalState, this, "AbortSignal");
      st.onabort = typeof fn === "function" ? fn : null;
    }

    throwIfAborted() {
      const st = requireSlot(signalState, this, "AbortSignal");
      if (st.aborted) throw st.reason;
    }

    addEventListener(type, listener, options) {
      const st = requireSlot(signalState, this, "AbortSignal");
      if (str(type) !== "abort") return;
      if (listener === null || listener === undefined) return;
      if (typeof listener !== "function" && typeof listener !== "object") {
        throw new TypeError_("Listener must be a function or an object");
      }
      let once = false;
      let optSignal = null;
      if (options !== null && typeof options === "object") {
        once = Boolean_(options.once);
        if (options.signal !== undefined && options.signal !== null) {
          if (!hasSlot(signalState, options.signal)) {
            throw new TypeError_("options.signal must be an AbortSignal");
          }
          optSignal = options.signal;
        }
      }
      if (optSignal && getSlot(signalState, optSignal).aborted) return;
      for (let i = 0; i < st.listeners.length; i++) {
        if (!st.listeners[i].removed && st.listeners[i].fn === listener) return;
      }
      const entry = { fn: listener, once: once, removed: false, unsub: null };
      if (optSignal) {
        entry.unsub = addInternalAbort(optSignal, function () {
          entry.removed = true;
        });
      }
      reflectApply(arrPush, st.listeners, [entry]);
    }

    removeEventListener(type, listener) {
      const st = requireSlot(signalState, this, "AbortSignal");
      if (str(type) !== "abort") return;
      for (let i = 0; i < st.listeners.length; i++) {
        if (st.listeners[i].fn === listener) {
          st.listeners[i].removed = true;
          if (st.listeners[i].unsub) st.listeners[i].unsub();
          removeItem(st.listeners, st.listeners[i]);
          break;
        }
      }
    }

    static abort(reason) {
      const sig = createSignal();
      const st = getSlot(signalState, sig);
      st.aborted = true;
      st.reason = reason === undefined ? new DOMException("This operation was aborted", "AbortError") : reason;
      return sig;
    }

    static timeout(milliseconds) {
      if (arguments.length < 1) {
        throw new TypeError_("AbortSignal.timeout requires 1 argument");
      }
      const ms = Number_(milliseconds);
      if (!isFinite_(ms) || ms < 0) {
        throw new TypeError_("AbortSignal.timeout requires a non-negative finite number");
      }
      const sig = createSignal();
      __bridge.setTimeout(function () {
        triggerAbort(sig, new DOMException("The operation timed out.", "TimeoutError"));
      }, mathFloor(ms));
      return sig;
    }

    static any(signals) {
      if (arguments.length < 1 || signals === null || signals === undefined) {
        throw new TypeError_("AbortSignal.any requires an iterable of AbortSignal");
      }
      const list = iterableToArray(signals);
      for (let i = 0; i < list.length; i++) {
        if (!hasSlot(signalState, list[i])) {
          throw new TypeError_("AbortSignal.any arguments must be AbortSignal instances");
        }
      }
      const out = createSignal();
      const outSt = getSlot(signalState, out);
      for (let i = 0; i < list.length; i++) {
        const srcSt = getSlot(signalState, list[i]);
        if (srcSt.aborted) {
          outSt.aborted = true;
          outSt.reason = srcSt.reason;
          return out;
        }
      }
      for (let i = 0; i < list.length; i++) {
        const srcSt = getSlot(signalState, list[i]);
        reflectApply(arrPush, srcSt.dependents, [out]);
        reflectApply(arrPush, outSt.cleanups, [
          function () {
            removeItem(srcSt.dependents, out);
          },
        ]);
      }
      return out;
    }
  }
  defineProperty(AbortSignal.prototype, symToStringTag, { value: "AbortSignal", configurable: true });

  class AbortController {
    constructor() {
      setSlot(controllerState, this, { signal: createSignal() });
    }

    get signal() {
      return requireSlot(controllerState, this, "AbortController").signal;
    }

    abort(reason) {
      const st = requireSlot(controllerState, this, "AbortController");
      triggerAbort(st.signal, reason);
    }
  }
  defineProperty(AbortController.prototype, symToStringTag, { value: "AbortController", configurable: true });

  // ---------- Headers ----------

  const TOKEN_SYMBOLS = objectCreate(null);
  for (const symbol of "!#$%&'*+-.^_`|~") TOKEN_SYMBOLS[symbol] = true;
  const headersState = new WeakMap_();

  // Header names and methods. No RegExp: `test` calls `exec`, which a script can change.
  function isToken(s) {
    for (let i = 0; i < s.length; i++) {
      const c = reflectApply(strCharCodeAt, s, [i]);
      const alphanumeric = (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a);
      if (!alphanumeric && !TOKEN_SYMBOLS[s[i]]) return false;
    }
    return s.length > 0;
  }

  function validateHeaderName(name) {
    const s = str(name);
    if (!isToken(s)) {
      throw new TypeError_("Invalid header name: " + s);
    }
    return toLower(s);
  }

  function isHttpWhitespace(code) {
    return code === 0x09 || code === 0x0a || code === 0x0d || code === 0x20;
  }

  function normalizeHeaderValue(value) {
    const s = str(value);
    let start = 0;
    let end = s.length;
    while (start < end && isHttpWhitespace(reflectApply(strCharCodeAt, s, [start]))) start++;
    while (end > start && isHttpWhitespace(reflectApply(strCharCodeAt, s, [end - 1]))) end--;
    const trimmed = start === 0 && end === s.length ? s : reflectApply(strSlice, s, [start, end]);
    for (let i = 0; i < trimmed.length; i++) {
      const code = reflectApply(strCharCodeAt, trimmed, [i]);
      if (code === 0x00 || code === 0x0a || code === 0x0d || code > 0xff) {
        throw new TypeError_("Invalid header value");
      }
    }
    return trimmed;
  }

  function appendHeaderRaw(st, lower, val) {
    if (lower === "set-cookie") {
      reflectApply(arrPush, st.list, [[lower, val]]);
      return;
    }
    for (let i = 0; i < st.list.length; i++) {
      if (st.list[i][0] === lower) {
        st.list[i][1] = st.list[i][1] + ", " + val;
        return;
      }
    }
    reflectApply(arrPush, st.list, [[lower, val]]);
  }

  function sortedHeaderEntries(st) {
    const copy = [];
    for (let i = 0; i < st.list.length; i++) {
      reflectApply(arrPush, copy, [[st.list[i][0], st.list[i][1]]]);
    }
    reflectApply(arrSort, copy, [comparePairs]);
    return copy;
  }

  function makeHeadersIterator(headers, kind) {
    const st = requireSlot(headersState, headers, "Headers");
    let i = 0;
    return makeIterator(function () {
      const entries = sortedHeaderEntries(st);
      if (i >= entries.length) return { value: undefined, done: true };
      const pair = entries[i++];
      if (kind === "key") return { value: pair[0], done: false };
      if (kind === "value") return { value: pair[1], done: false };
      return { value: pair, done: false };
    });
  }

  class Headers {
    constructor(init) {
      const st = { list: [], immutable: false };
      setSlot(headersState, this, st);
      if (init === undefined) return;
      if (init === null || (typeof init !== "object" && typeof init !== "function")) {
        throw new TypeError_("Headers init must be an object or iterable");
      }
      if (hasSlot(headersState, init)) {
        const src = getSlot(headersState, init).list;
        for (let i = 0; i < src.length; i++) {
          appendHeaderRaw(st, src[i][0], src[i][1]);
        }
        return;
      }
      if (typeof init[symIterator] === "function") {
        const pairs = iterableToArray(init);
        for (let i = 0; i < pairs.length; i++) {
          const item = pairs[i];
          if (item === null || item === undefined || typeof item !== "object") {
            throw new TypeError_("Headers sequence item must be a [name, value] pair");
          }
          const pair = iterableToArray(item);
          if (pair.length !== 2) {
            throw new TypeError_("Headers sequence item must have length 2");
          }
          appendHeaderRaw(st, validateHeaderName(pair[0]), normalizeHeaderValue(pair[1]));
        }
        return;
      }
      const keys = objectKeys(init);
      for (let i = 0; i < keys.length; i++) {
        const k = keys[i];
        appendHeaderRaw(st, validateHeaderName(k), normalizeHeaderValue(init[k]));
      }
    }

    append(name, value) {
      if (arguments.length < 2) throw new TypeError_("Headers.append requires 2 arguments");
      const st = requireSlot(headersState, this, "Headers");
      if (st.immutable) throw new TypeError_("Headers are immutable");
      appendHeaderRaw(st, validateHeaderName(name), normalizeHeaderValue(value));
    }

    delete(name) {
      if (arguments.length < 1) throw new TypeError_("Headers.delete requires 1 argument");
      const st = requireSlot(headersState, this, "Headers");
      if (st.immutable) throw new TypeError_("Headers are immutable");
      deletePairs(st.list, validateHeaderName(name));
    }

    get(name) {
      if (arguments.length < 1) throw new TypeError_("Headers.get requires 1 argument");
      const st = requireSlot(headersState, this, "Headers");
      const lower = validateHeaderName(name);
      if (lower === "set-cookie") {
        const vals = [];
        for (let i = 0; i < st.list.length; i++) {
          if (st.list[i][0] === "set-cookie") reflectApply(arrPush, vals, [st.list[i][1]]);
        }
        return vals.length === 0 ? null : reflectApply(arrJoin, vals, [", "]);
      }
      for (let i = 0; i < st.list.length; i++) {
        if (st.list[i][0] === lower) return st.list[i][1];
      }
      return null;
    }

    getSetCookie() {
      const st = requireSlot(headersState, this, "Headers");
      const vals = [];
      for (let i = 0; i < st.list.length; i++) {
        if (st.list[i][0] === "set-cookie") reflectApply(arrPush, vals, [st.list[i][1]]);
      }
      return vals;
    }

    has(name) {
      if (arguments.length < 1) throw new TypeError_("Headers.has requires 1 argument");
      const st = requireSlot(headersState, this, "Headers");
      return hasPair(st.list, validateHeaderName(name));
    }

    set(name, value) {
      if (arguments.length < 2) throw new TypeError_("Headers.set requires 2 arguments");
      const st = requireSlot(headersState, this, "Headers");
      if (st.immutable) throw new TypeError_("Headers are immutable");
      const lower = validateHeaderName(name);
      setPair(st.list, lower, normalizeHeaderValue(value));
    }

    entries() {
      return makeHeadersIterator(this, "entry");
    }

    keys() {
      return makeHeadersIterator(this, "key");
    }

    values() {
      return makeHeadersIterator(this, "value");
    }

    forEach(callback, thisArg) {
      if (typeof callback !== "function") throw new TypeError_("Headers.forEach callback must be a function");
      const entries = sortedHeaderEntries(requireSlot(headersState, this, "Headers"));
      for (let i = 0; i < entries.length; i++) {
        reflectApply(callback, thisArg, [entries[i][1], entries[i][0], this]);
      }
    }
  }
  Headers.prototype[symIterator] = Headers.prototype.entries;
  defineProperty(Headers.prototype, symToStringTag, { value: "Headers", configurable: true });

  // ---------- URL & URLSearchParams ----------

  const urlState = new WeakMap_();
  const spState = new WeakMap_();
  const URL_TOKEN = {};

  function notifyLinkedUrl(spSt) {
    if (!spSt.url) return;
    const serialized = __host.formSerialize(spSt.list);
    const uSt = getSlot(urlState, spSt.url);
    const next = __host.urlSet(uSt.parts[0], "searchParams", serialized);
    if (next) uSt.parts = next;
  }

  function syncSearchParamsFromUrl(uSt) {
    if (!uSt.sp) return;
    const spSt = getSlot(spState, uSt.sp);
    spSt.list = __host.formParse(uSt.parts[9]);
  }

  function makeSpIterator(sp, kind) {
    const st = requireSlot(spState, sp, "URLSearchParams");
    let i = 0;
    return makeIterator(function () {
      if (i >= st.list.length) return { value: undefined, done: true };
      const pair = st.list[i++];
      if (kind === "key") return { value: pair[0], done: false };
      if (kind === "value") return { value: pair[1], done: false };
      return { value: [pair[0], pair[1]], done: false };
    });
  }

  class URLSearchParams {
    constructor(init) {
      const st = { list: [], url: null };
      setSlot(spState, this, st);
      if (init === undefined) return;
      if (hasSlot(spState, init)) {
        const src = getSlot(spState, init).list;
        for (let i = 0; i < src.length; i++) {
          reflectApply(arrPush, st.list, [[src[i][0], src[i][1]]]);
        }
        return;
      }
      if (init !== null && (typeof init === "object" || typeof init === "function")) {
        if (typeof init[symIterator] === "function") {
          const items = iterableToArray(init);
          for (let i = 0; i < items.length; i++) {
            const item = items[i];
            if (item === null || item === undefined || typeof item !== "object") {
              throw new TypeError_("URLSearchParams sequence item must be a [name, value] pair");
            }
            const pair = iterableToArray(item);
            if (pair.length !== 2) {
              throw new TypeError_("URLSearchParams sequence item must have length 2");
            }
            reflectApply(arrPush, st.list, [[usv(pair[0]), usv(pair[1])]]);
          }
          return;
        }
        const keys = objectKeys(init);
        for (let i = 0; i < keys.length; i++) {
          setPair(st.list, usv(keys[i]), usv(init[keys[i]]));
        }
        return;
      }
      st.list = __host.formParse(usv(init));
    }

    get size() {
      return requireSlot(spState, this, "URLSearchParams").list.length;
    }

    append(name, value) {
      if (arguments.length < 2) throw new TypeError_("URLSearchParams.append requires 2 arguments");
      const st = requireSlot(spState, this, "URLSearchParams");
      reflectApply(arrPush, st.list, [[usv(name), usv(value)]]);
      notifyLinkedUrl(st);
    }

    delete(name, value) {
      if (arguments.length < 1) throw new TypeError_("URLSearchParams.delete requires 1 argument");
      const st = requireSlot(spState, this, "URLSearchParams");
      const k = usv(name);
      const hasVal = value !== undefined;
      deletePairs(st.list, k, hasVal ? usv(value) : undefined);
      notifyLinkedUrl(st);
    }

    get(name) {
      if (arguments.length < 1) throw new TypeError_("URLSearchParams.get requires 1 argument");
      const st = requireSlot(spState, this, "URLSearchParams");
      const k = usv(name);
      for (let i = 0; i < st.list.length; i++) {
        if (st.list[i][0] === k) return st.list[i][1];
      }
      return null;
    }

    getAll(name) {
      if (arguments.length < 1) throw new TypeError_("URLSearchParams.getAll requires 1 argument");
      const st = requireSlot(spState, this, "URLSearchParams");
      const k = usv(name);
      const out = [];
      for (let i = 0; i < st.list.length; i++) {
        if (st.list[i][0] === k) reflectApply(arrPush, out, [st.list[i][1]]);
      }
      return out;
    }

    has(name, value) {
      if (arguments.length < 1) throw new TypeError_("URLSearchParams.has requires 1 argument");
      const st = requireSlot(spState, this, "URLSearchParams");
      const k = usv(name);
      const hasVal = value !== undefined;
      const v = hasVal ? usv(value) : "";
      for (let i = 0; i < st.list.length; i++) {
        if (st.list[i][0] === k && (!hasVal || st.list[i][1] === v)) return true;
      }
      return false;
    }

    set(name, value) {
      if (arguments.length < 2) throw new TypeError_("URLSearchParams.set requires 2 arguments");
      const st = requireSlot(spState, this, "URLSearchParams");
      const k = usv(name);
      setPair(st.list, k, usv(value));
      notifyLinkedUrl(st);
    }

    sort() {
      const st = requireSlot(spState, this, "URLSearchParams");
      reflectApply(arrSort, st.list, [comparePairs]);
      notifyLinkedUrl(st);
    }

    toString() {
      const st = requireSlot(spState, this, "URLSearchParams");
      return __host.formSerialize(st.list);
    }

    entries() {
      return makeSpIterator(this, "entry");
    }

    keys() {
      return makeSpIterator(this, "key");
    }

    values() {
      return makeSpIterator(this, "value");
    }

    forEach(callback, thisArg) {
      if (typeof callback !== "function") throw new TypeError_("URLSearchParams.forEach callback must be a function");
      const st = requireSlot(spState, this, "URLSearchParams");
      for (let i = 0; i < st.list.length; i++) {
        reflectApply(callback, thisArg, [st.list[i][1], st.list[i][0], this]);
      }
    }
  }
  URLSearchParams.prototype[symIterator] = URLSearchParams.prototype.entries;
  defineProperty(URLSearchParams.prototype, symToStringTag, { value: "URLSearchParams", configurable: true });

  function urlSetPart(urlObj, part, value, syncSp) {
    const st = requireSlot(urlState, urlObj, "URL");
    const next = __host.urlSet(st.parts[0], part, str(value));
    if (!next) {
      if (part === "href") throw new TypeError_("Invalid URL");
      return;
    }
    st.parts = next;
    if (syncSp) syncSearchParamsFromUrl(st);
  }

  class URL {
    constructor(url, base) {
      if (url === URL_TOKEN) {
        setSlot(urlState, this, { parts: base, sp: null });
        return;
      }
      if (arguments.length < 1) throw new TypeError_("URL constructor requires at least 1 argument");
      const baseStr = base === undefined ? null : str(base);
      const parts = __host.urlParse(str(url), baseStr);
      if (!parts) throw new TypeError_("Invalid URL");
      setSlot(urlState, this, { parts: parts, sp: null });
    }

    get href() {
      return requireSlot(urlState, this, "URL").parts[0];
    }
    set href(v) {
      urlSetPart(this, "href", v, true);
    }

    get origin() {
      return requireSlot(urlState, this, "URL").parts[1];
    }

    get protocol() {
      return requireSlot(urlState, this, "URL").parts[2];
    }
    set protocol(v) {
      urlSetPart(this, "protocol", v, false);
    }

    get username() {
      return requireSlot(urlState, this, "URL").parts[3];
    }
    set username(v) {
      urlSetPart(this, "username", v, false);
    }

    get password() {
      return requireSlot(urlState, this, "URL").parts[4];
    }
    set password(v) {
      urlSetPart(this, "password", v, false);
    }

    get host() {
      return requireSlot(urlState, this, "URL").parts[5];
    }
    set host(v) {
      urlSetPart(this, "host", v, false);
    }

    get hostname() {
      return requireSlot(urlState, this, "URL").parts[6];
    }
    set hostname(v) {
      urlSetPart(this, "hostname", v, false);
    }

    get port() {
      return requireSlot(urlState, this, "URL").parts[7];
    }
    set port(v) {
      urlSetPart(this, "port", v, false);
    }

    get pathname() {
      return requireSlot(urlState, this, "URL").parts[8];
    }
    set pathname(v) {
      urlSetPart(this, "pathname", v, false);
    }

    get search() {
      return requireSlot(urlState, this, "URL").parts[9];
    }
    set search(v) {
      urlSetPart(this, "search", v, true);
    }

    get searchParams() {
      const st = requireSlot(urlState, this, "URL");
      if (!st.sp) {
        const sp = new URLSearchParams(st.parts[9]);
        getSlot(spState, sp).url = this;
        st.sp = sp;
      }
      return st.sp;
    }

    get hash() {
      return requireSlot(urlState, this, "URL").parts[10];
    }
    set hash(v) {
      urlSetPart(this, "hash", v, false);
    }

    toString() {
      return requireSlot(urlState, this, "URL").parts[0];
    }

    toJSON() {
      return requireSlot(urlState, this, "URL").parts[0];
    }

    static canParse(url, base) {
      if (arguments.length < 1) throw new TypeError_("URL.canParse requires at least 1 argument");
      const baseStr = base === undefined ? null : str(base);
      return Boolean_(__host.urlParse(str(url), baseStr));
    }

    static parse(url, base) {
      if (arguments.length < 1) throw new TypeError_("URL.parse requires at least 1 argument");
      const baseStr = base === undefined ? null : str(base);
      const parts = __host.urlParse(str(url), baseStr);
      return parts ? new URL(URL_TOKEN, parts) : null;
    }
  }
  defineProperty(URL.prototype, symToStringTag, { value: "URL", configurable: true });

  // ---------- TextEncoder, TextDecoder, atob, btoa ----------

  const decoderState = new WeakMap_();
  const UTF8_LABELS = {
    "utf-8": true,
    utf8: true,
    "unicode-1-1-utf-8": true,
    unicode11utf8: true,
    unicode20utf8: true,
    "x-unicode20utf8": true,
  };

  function trimAsciiWhitespace(s) {
    let start = 0;
    let end = s.length;
    while (start < end) {
      const c = reflectApply(strCharCodeAt, s, [start]);
      if (c === 0x09 || c === 0x0a || c === 0x0c || c === 0x0d || c === 0x20) start++;
      else break;
    }
    while (end > start) {
      const c = reflectApply(strCharCodeAt, s, [end - 1]);
      if (c === 0x09 || c === 0x0a || c === 0x0c || c === 0x0d || c === 0x20) end--;
      else break;
    }
    return reflectApply(strSlice, s, [start, end]);
  }

  class TextEncoder {
    get encoding() {
      return "utf-8";
    }

    encode(input) {
      return __host.utf8Encode(input === undefined ? "" : str(input));
    }

    encodeInto(source, destination) {
      if (arguments.length < 2) throw new TypeError_("TextEncoder.encodeInto requires 2 arguments");
      if (!isUint8Array(destination)) {
        throw new TypeError_("TextEncoder.encodeInto destination must be a Uint8Array");
      }
      const pair = __host.utf8EncodeInto(str(source), destination);
      return { read: pair[0], written: pair[1] };
    }
  }
  defineProperty(TextEncoder.prototype, symToStringTag, { value: "TextEncoder", configurable: true });

  class TextDecoder {
    constructor(label, options) {
      const raw = label === undefined ? "utf-8" : str(label);
      const norm = toLower(trimAsciiWhitespace(raw));
      if (!hasKey(UTF8_LABELS, norm)) {
        throw new RangeError_("The encoding label provided ('" + raw + "') is invalid.");
      }
      let fatal = false;
      let ignoreBOM = false;
      if (options !== undefined && options !== null) {
        if (typeof options !== "object") {
          throw new TypeError_("TextDecoder options must be an object");
        }
        fatal = Boolean_(options.fatal);
        ignoreBOM = Boolean_(options.ignoreBOM);
      }
      setSlot(decoderState, this, {
        fatal: fatal,
        ignoreBOM: ignoreBOM,
        pending: null,
        bomSeen: false,
      });
    }

    get encoding() {
      return "utf-8";
    }

    get fatal() {
      return requireSlot(decoderState, this, "TextDecoder").fatal;
    }

    get ignoreBOM() {
      return requireSlot(decoderState, this, "TextDecoder").ignoreBOM;
    }

    decode(input, options) {
      const st = requireSlot(decoderState, this, "TextDecoder");
      let stream = false;
      if (options !== undefined && options !== null) {
        if (typeof options !== "object") {
          throw new TypeError_("TextDecoder.decode options must be an object");
        }
        stream = Boolean_(options.stream);
      }
      let view;
      if (input === undefined) {
        view = new Uint8Array_(0);
      } else {
        view = viewToUint8(input);
        if (!view) {
          throw new TypeError_("TextDecoder.decode input must be an ArrayBuffer or ArrayBufferView");
        }
      }
      try {
        const res = __host.utf8Decode(view, st.pending, st.fatal, st.ignoreBOM, st.bomSeen, stream);
        st.pending = res[1];
        st.bomSeen = res[2];
        return res[0];
      } catch (err) {
        st.pending = null;
        st.bomSeen = false;
        throw err;
      }
    }
  }
  defineProperty(TextDecoder.prototype, symToStringTag, { value: "TextDecoder", configurable: true });

  function btoa(data) {
    if (arguments.length < 1) throw new TypeError_("btoa requires 1 argument");
    const out = __host.btoa(str(data));
    if (typeof out !== "string") {
      throw new DOMException(
        "The string to be encoded contains characters outside of the Latin1 range.",
        "InvalidCharacterError"
      );
    }
    return out;
  }

  function atob(data) {
    if (arguments.length < 1) throw new TypeError_("atob requires 1 argument");
    const out = __host.atob(str(data));
    if (typeof out !== "string") {
      throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
    }
    return out;
  }

  // ---------- Body helpers (shared by Request and Response) ----------

  function extractBody(body) {
    if (body === null || body === undefined) {
      return { body: null, contentType: null };
    }
    if (typeof body === "string") {
      return { body: { kind: "text", text: usv(body) }, contentType: "text/plain;charset=UTF-8" };
    }
    if (hasSlot(spState, body)) {
      return {
        body: { kind: "text", text: __host.formSerialize(getSlot(spState, body).list) },
        contentType: "application/x-www-form-urlencoded;charset=UTF-8",
      };
    }
    const view = viewToUint8(body);
    if (view) {
      return { body: { kind: "bytes", bytes: __host.copyBytes(view) }, contentType: null };
    }
    throw new TypeError_("Body must be a string, URLSearchParams, ArrayBuffer, or TypedArray");
  }

  function cloneBody(body) {
    if (!body) return null;
    if (body.kind === "bytes") {
      return { kind: "bytes", bytes: __host.copyBytes(body.bytes) };
    }
    return body;
  }

  function bodyText(body) {
    if (!body) return "";
    if (body.kind === "bytes") return __host.utf8Decode(body.bytes, null, false, false, false, false)[0];
    if (body.kind === "base64") return __host.base64ToUtf8(body.base64);
    const text = body.text;
    return reflectApply(strCharCodeAt, text, [0]) === 0xfeff ? reflectApply(strSlice, text, [1]) : text;
  }

  function bodyJson(body) {
    return jsonParse(bodyText(body));
  }

  function bodyBytes(body) {
    if (!body) return new Uint8Array_(0);
    if (body.kind === "bytes") return body.bytes;
    return body.kind === "text" ? __host.utf8Encode(body.text) : __host.base64Decode(body.base64);
  }

  function bodyArrayBuffer(body) {
    return reflectApply(taBufferGet, bodyBytes(body), []);
  }

  function readBody(st, read) {
    try {
      if (st.bodyUsed) throw new TypeError_("Body has already been consumed.");
      const body = st.body;
      if (body !== null) {
        st.bodyUsed = true;
        st.body = null;
      }
      return reflectApply(promiseResolve, Promise_, [read(body)]);
    } catch (err) {
      return reflectApply(promiseReject, Promise_, [err]);
    }
  }

  // ---------- Request ----------

  const requestState = new WeakMap_();
  const REQUEST_TOKEN = {};
  const STANDARD_METHODS = {
    DELETE: true,
    GET: true,
    HEAD: true,
    OPTIONS: true,
    POST: true,
    PUT: true,
  };
  const FORBIDDEN_METHODS = {
    CONNECT: true,
    TRACE: true,
    TRACK: true,
  };

  function normalizeMethod(method) {
    const s = str(method);
    if (!isToken(s)) {
      throw new TypeError_("Invalid HTTP method: " + s);
    }
    const upper = toUpper(s);
    if (hasKey(FORBIDDEN_METHODS, upper)) {
      throw new TypeError_("Forbidden HTTP method: " + s);
    }
    return hasKey(STANDARD_METHODS, upper) ? upper : s;
  }

  function validateRedirect(redirect) {
    const s = str(redirect);
    if (s !== "follow" && s !== "error" && s !== "manual") {
      throw new TypeError_("Invalid redirect mode: " + s);
    }
    return s;
  }

  class Request {
    constructor(input, init) {
      if (input === REQUEST_TOKEN) {
        setSlot(requestState, this, init);
        return;
      }
      if (arguments.length < 1) throw new TypeError_("Request constructor requires at least 1 argument");
      if (init !== undefined && init !== null && typeof init !== "object") {
        throw new TypeError_("Request init must be an object");
      }
      const o = init || {};

      let url;
      let method = "GET";
      let headers;
      let redirect = "follow";
      let signal = null;
      let body = null;
      let inputReqSt = null;

      if (hasSlot(requestState, input)) {
        inputReqSt = getSlot(requestState, input);
        url = inputReqSt.url;
        method = inputReqSt.method;
        headers = new Headers(inputReqSt.headers);
        redirect = inputReqSt.redirect;
        signal = inputReqSt.signal;
      } else {
        const parts = __host.urlParse(str(input), null);
        if (!parts) throw new TypeError_("Invalid URL");
        if (parts[3] || parts[4]) throw new TypeError_("Request URL must not include credentials");
        url = parts[0];
        headers = new Headers();
      }

      if (o.method !== undefined) {
        method = normalizeMethod(o.method);
      }
      if (o.headers !== undefined) {
        headers = new Headers(o.headers);
      }
      if (o.redirect !== undefined) {
        redirect = validateRedirect(o.redirect);
      }
      if (o.signal !== undefined) {
        if (o.signal === null) {
          signal = null;
        } else if (hasSlot(signalState, o.signal)) {
          signal = o.signal;
        } else {
          throw new TypeError_("Request init.signal must be an AbortSignal or null");
        }
      }

      const finalSignal = signal ? linkSignal(signal) : createSignal();

      const hasInitBody = o.body !== undefined && o.body !== null;
      if (hasInitBody) {
        if (method === "GET" || method === "HEAD") {
          throw new TypeError_("Request with GET/HEAD method cannot have body.");
        }
        const extracted = extractBody(o.body);
        body = extracted.body;
        if (extracted.contentType) {
          const hSt = getSlot(headersState, headers);
          if (!hasPair(hSt.list, "content-type")) setPair(hSt.list, "content-type", extracted.contentType);
        }
      } else if (inputReqSt && o.body === undefined) {
        if (inputReqSt.bodyUsed) {
          throw new TypeError_("Cannot construct a Request with a Request object that has already been used.");
        }
        if (inputReqSt.body !== null) {
          if (method === "GET" || method === "HEAD") {
            throw new TypeError_("Request with GET/HEAD method cannot have body.");
          }
          body = inputReqSt.body;
          inputReqSt.bodyUsed = true;
          inputReqSt.body = null;
        }
      }

      setSlot(requestState, this, {
        url: url,
        method: method,
        headers: headers,
        redirect: redirect,
        signal: finalSignal,
        body: body,
        bodyUsed: false,
      });
    }

    get url() {
      return requireSlot(requestState, this, "Request").url;
    }
    get method() {
      return requireSlot(requestState, this, "Request").method;
    }
    get headers() {
      return requireSlot(requestState, this, "Request").headers;
    }
    get redirect() {
      return requireSlot(requestState, this, "Request").redirect;
    }
    get signal() {
      return requireSlot(requestState, this, "Request").signal;
    }
    get body() {
      requireSlot(requestState, this, "Request");
      return null;
    }
    get bodyUsed() {
      return requireSlot(requestState, this, "Request").bodyUsed;
    }

    text() {
      return readBody(requireSlot(requestState, this, "Request"), bodyText);
    }
    json() {
      return readBody(requireSlot(requestState, this, "Request"), bodyJson);
    }
    bytes() {
      return readBody(requireSlot(requestState, this, "Request"), bodyBytes);
    }
    arrayBuffer() {
      return readBody(requireSlot(requestState, this, "Request"), bodyArrayBuffer);
    }

    clone() {
      const st = requireSlot(requestState, this, "Request");
      if (st.bodyUsed) throw new TypeError_("Body has already been consumed.");
      return new Request(REQUEST_TOKEN, {
        url: st.url,
        method: st.method,
        headers: new Headers(st.headers),
        redirect: st.redirect,
        signal: linkSignal(st.signal),
        body: cloneBody(st.body),
        bodyUsed: false,
      });
    }
  }
  defineProperty(Request.prototype, symToStringTag, { value: "Request", configurable: true });

  // ---------- Response ----------

  const responseState = new WeakMap_();
  const RESPONSE_TOKEN = {};

  function validateStatusText(text) {
    const s = str(text);
    for (let i = 0; i < s.length; i++) {
      const c = reflectApply(strCharCodeAt, s, [i]);
      if (!(c === 0x09 || (c >= 0x20 && c <= 0x7e) || (c >= 0x80 && c <= 0xff))) {
        throw new TypeError_("Invalid statusText");
      }
    }
    return s;
  }

  class Response {
    constructor(body, init) {
      if (body === RESPONSE_TOKEN) {
        setSlot(responseState, this, init);
        return;
      }
      if (init !== undefined && init !== null && typeof init !== "object") {
        throw new TypeError_("Response init must be an object");
      }
      const o = init || {};
      const status = o.status === undefined ? 200 : Number_(o.status);
      if (!isFinite_(status) || status < 200 || status > 599 || mathFloor(status) !== status) {
        throw new RangeError_("Response status must be an integer between 200 and 599");
      }
      const statusText = o.statusText === undefined ? "" : validateStatusText(o.statusText);
      const headers = new Headers(o.headers);

      const isNullBodyStatus = status === 204 || status === 205 || status === 304;
      if (isNullBodyStatus && body !== undefined && body !== null) {
        throw new TypeError_("Response with null body status cannot have body");
      }
      const extracted = extractBody(body);
      if (extracted.contentType) {
        const hSt = getSlot(headersState, headers);
        if (!hasPair(hSt.list, "content-type")) setPair(hSt.list, "content-type", extracted.contentType);
      }

      setSlot(responseState, this, {
        type: "default",
        url: "",
        redirected: false,
        status: status,
        statusText: statusText,
        headers: headers,
        body: extracted.body,
        bodyUsed: false,
      });
    }

    get type() {
      return requireSlot(responseState, this, "Response").type;
    }
    get url() {
      return requireSlot(responseState, this, "Response").url;
    }
    get redirected() {
      return requireSlot(responseState, this, "Response").redirected;
    }
    get status() {
      return requireSlot(responseState, this, "Response").status;
    }
    get ok() {
      const s = requireSlot(responseState, this, "Response").status;
      return s >= 200 && s <= 299;
    }
    get statusText() {
      return requireSlot(responseState, this, "Response").statusText;
    }
    get headers() {
      return requireSlot(responseState, this, "Response").headers;
    }
    get body() {
      requireSlot(responseState, this, "Response");
      return null;
    }
    get bodyUsed() {
      return requireSlot(responseState, this, "Response").bodyUsed;
    }

    text() {
      return readBody(requireSlot(responseState, this, "Response"), bodyText);
    }
    json() {
      return readBody(requireSlot(responseState, this, "Response"), bodyJson);
    }
    bytes() {
      return readBody(requireSlot(responseState, this, "Response"), bodyBytes);
    }
    arrayBuffer() {
      return readBody(requireSlot(responseState, this, "Response"), bodyArrayBuffer);
    }

    clone() {
      const st = requireSlot(responseState, this, "Response");
      if (st.bodyUsed) throw new TypeError_("Body has already been consumed.");
      const clonedHeaders = new Headers(st.headers);
      if (getSlot(headersState, st.headers).immutable) {
        getSlot(headersState, clonedHeaders).immutable = true;
      }
      return new Response(RESPONSE_TOKEN, {
        type: st.type,
        url: st.url,
        redirected: st.redirected,
        status: st.status,
        statusText: st.statusText,
        headers: clonedHeaders,
        body: cloneBody(st.body),
        bodyUsed: false,
      });
    }

    static json(data, init) {
      if (arguments.length < 1) throw new TypeError_("Response.json requires at least 1 argument");
      const str = jsonStringify(data);
      if (str === undefined) {
        throw new TypeError_("Value is not JSON serializable");
      }
      if (init !== undefined && init !== null && typeof init !== "object") {
        throw new TypeError_("Response init must be an object");
      }
      const o = init || {};
      const headers = new Headers(o.headers);
      const hSt = getSlot(headersState, headers);
      if (!hasPair(hSt.list, "content-type")) {
        setPair(hSt.list, "content-type", "application/json");
      }
      return new Response(str, { status: o.status, statusText: o.statusText, headers: headers });
    }

    static error() {
      const headers = new Headers();
      getSlot(headersState, headers).immutable = true;
      return new Response(RESPONSE_TOKEN, {
        type: "error",
        url: "",
        redirected: false,
        status: 0,
        statusText: "",
        headers: headers,
        body: null,
        bodyUsed: false,
      });
    }
  }
  defineProperty(Response.prototype, symToStringTag, { value: "Response", configurable: true });

  // ---------- fetch ----------

  // Longer texts go as base64: written as JSON a text can grow sixfold, past what one message holds.
  const MAX_PLAIN_TEXT = 1000000;

  let nextFetchId = 1;

  function buildResponseFromFetch(data) {
    const headers = new Headers();
    const hSt = getSlot(headersState, headers);
    if (data && data.headers && typeof data.headers.length === "number") {
      for (let i = 0; i < data.headers.length; i++) {
        const pair = data.headers[i];
        if (pair && pair.length >= 2) {
          appendHeaderRaw(hSt, toLower(str(pair[0])), str(pair[1]));
        }
      }
    }
    hSt.immutable = true;
    let body = null;
    if (data && data.body !== null && data.body !== undefined) {
      if (typeof data.body.text === "string") {
        body = { kind: "text", text: data.body.text };
      } else if (typeof data.body.base64 === "string") {
        body = { kind: "base64", base64: data.body.base64 };
      }
    }
    return new Response(RESPONSE_TOKEN, {
      type: "default",
      url: data && typeof data.url === "string" ? data.url : "",
      redirected: Boolean_(data && data.redirected),
      status: data && typeof data.status === "number" ? data.status : 0,
      statusText: data && typeof data.statusText === "string" ? data.statusText : "",
      headers: headers,
      body: body,
      bodyUsed: false,
    });
  }

  function fetch(input, init) {
    return new Promise_(function (resolve, reject) {
      let timeoutMs = null;
      if (init !== undefined && init !== null) {
        if (typeof init !== "object") {
          reject(new TypeError_("fetch init must be an object"));
          return;
        }
        if (init.timeout !== undefined && init.timeout !== null) {
          if (typeof init.timeout !== "number" || !isFinite_(init.timeout) || init.timeout < 0) {
            reject(new TypeError_("timeout must be a non-negative finite number"));
            return;
          }
          timeoutMs = mathFloor(init.timeout);
        }
      }

      let req;
      try {
        req = new Request(input, init);
      } catch (err) {
        reject(err);
        return;
      }

      const reqSt = getSlot(requestState, req);
      const signal = reqSt.signal;
      const sigSt = getSlot(signalState, signal);
      if (sigSt.aborted) {
        reject(sigSt.reason);
        return;
      }

      const headerPairs = sortedHeaderEntries(getSlot(headersState, reqSt.headers));
      const fetchId = nextFetchId++;
      let paramsJson;
      try {
        const body = reqSt.body;
        let wireBody = null;
        if (body !== null) {
          reqSt.body = null;
          wireBody =
            body.kind === "text" && body.text.length <= MAX_PLAIN_TEXT
              ? { text: body.text }
              : { base64: __host.base64Encode(bodyBytes(body)) };
        }
        paramsJson = jsonStringify({
          id: fetchId,
          url: reqSt.url,
          method: reqSt.method,
          headers: headerPairs,
          body: wireBody,
          redirect: reqSt.redirect,
          timeout: timeoutMs,
        });
      } catch (err) {
        reject(err);
        return;
      }

      let settled = false;
      let started = false;

      // Nothing may keep the answer alive in a circle: that is freed late, and bodies are large.
      function finish() {
        unlinkSignal(sigSt);
        sigSt.internal.length = 0;
      }

      function onOk(data) {
        finish();
        if (settled) return;
        settled = true;
        try {
          resolve(buildResponseFromFetch(data));
        } catch (err) {
          reject(err);
        }
      }

      function onErr(err) {
        finish();
        if (settled) return;
        settled = true;
        const msg = err instanceof Error_ ? err.message : str(err);
        reject(new TypeError_(msg));
      }

      const cancelQueued = __bridge.enqueueHttp(paramsJson, onOk, onErr, function () {
        started = true;
      });
      addInternalAbort(signal, function () {
        if (settled) return;
        settled = true;
        if (started) __bridge.sendAbort(fetchId);
        else cancelQueued();
        reject(sigSt.reason);
      });
    });
  }

  // ---------- sockets (`baton.socket`) and local apps (`baton.ipc`) ----------

  const MAX_SOCKETS = 16;
  // One `socket.write` carries at most this: a message holds 8 MB and Baton takes 5 MB.
  const WRITE_PIECE = 1024 * 1024;
  const SOCKET_CLOSED = texts.socketClosed;

  let nextSocketId = 1;
  // Open or connecting.
  let openSockets = 0;

  function optionalString(value, name) {
    if (value === undefined || value === null) return null;
    if (typeof value !== "string") throw new TypeError_(name + " must be a string");
    return usv(value);
  }

  // A copy: the script may change its buffer before the data is sent.
  function dataToBytes(data) {
    if (typeof data === "string") {
      return __host.utf8Encode(data);
    }
    const view = viewToUint8(data);
    if (!view) throw new TypeError_("data must be a string, ArrayBuffer, or TypedArray");
    return __host.copyBytes(view);
  }

  function pemOption(val, name) {
    if (val === undefined || val === null) return null;
    if (typeof val === "string") return usv(val);
    if (typeof val === "object") {
      const file = val.file;
      if (typeof file === "string" && file.length > 0) return plain({ file: usv(file) });
    }
    throw new TypeError_(name + " must be a string or { file }");
  }

  function alpnOption(val) {
    if (val === undefined || val === null) return null;
    if (!isArray(val)) throw new TypeError_("alpn must be an array of strings");
    const len = val.length;
    if (len > 8) throw new TypeError_("alpn can have up to 8 protocols");
    const out = [];
    for (let i = 0; i < len; i++) {
      const item = val[i];
      if (typeof item !== "string" || item.length === 0 || item.length > 255) {
        throw new TypeError_("Each alpn protocol must be 1 to 255 ASCII characters");
      }
      for (let j = 0; j < item.length; j++) {
        if (reflectApply(strCharCodeAt, item, [j]) > 0x7f) {
          throw new TypeError_("Each alpn protocol must be 1 to 255 ASCII characters");
        }
      }
      reflectApply(arrPush, out, [item]);
    }
    return plain(out);
  }

  function tlsOptions(value, allowWrap) {
    if (typeof value !== "object" || value === null) throw new TypeError_("TLS options must be an object");
    const verify = value.verify;
    // Nothing but `false` itself may turn the check off.
    if (verify !== undefined && typeof verify !== "boolean") throw new TypeError_("verify must be a boolean");
    const servername = optionalString(value.servername, "servername");
    const ca = pemOption(value.ca, "ca");
    const cert = pemOption(value.cert, "cert");
    const key = pemOption(value.key, "key");
    if ((cert === null) !== (key === null)) {
      throw new TypeError_("cert and key must be given together");
    }
    const alpn = alpnOption(value.alpn);
    const wrap = value.wrap;
    if (wrap !== undefined && wrap !== null) {
      if (!allowWrap) throw new TypeError_("wrap is only allowed with startTls");
      if (wrap !== "tds") throw new TypeError_('wrap must be "tds"');
    }
    const out = plain({
      servername: servername,
      verify: verify !== false,
      ca: ca,
      cert: cert,
      key: key,
      alpn: alpn,
    });
    if (allowWrap) out.wrap = wrap === "tds" ? "tds" : null;
    return out;
  }

  function pickPem() {
    return new Promise_(function (resolve, reject) {
      __bridge.request("socket.pickPem", plain({}), resolve, reject);
    });
  }

  // Asks for a connection under a new number, within the limit both kinds share; `options` has the `timeout` and `signal`
  // of the caller, `ask` gives the params for the number. Checks throw: the executor around rejects then.
  function openSocket(options, method, ask, tls, resolve, reject) {
    let timeout = options.timeout;
    if (timeout === undefined || timeout === null) {
      timeout = null;
    } else if (typeof timeout !== "number" || !isFinite_(timeout) || timeout < 0) {
      throw new TypeError_("timeout must be a non-negative finite number");
    } else {
      timeout = mathFloor(timeout);
    }
    const signal = options.signal;
    let signalSt = null;
    if (signal !== undefined && signal !== null) {
      signalSt = getSlot(signalState, signal);
      if (!signalSt) throw new TypeError_("signal must be an AbortSignal");
      if (signalSt.aborted) {
        reject(signalSt.reason);
        return;
      }
    }
    if (openSockets >= MAX_SOCKETS) throw new Error_(texts.tooManySockets);

    const id = nextSocketId++;
    openSockets++;
    let settled = false;
    let unwatch = null;

    function settle() {
      if (settled) return false;
      settled = true;
      if (unwatch) unwatch();
      return true;
    }
    function fail(err) {
      if (!settle()) return;
      openSockets--;
      reject(err);
    }

    __bridge.request(
      method,
      ask(id, timeout),
      function () {
        if (settle()) resolve(makeSocket(id, tls));
      },
      fail
    );
    if (signalSt && !settled) {
      unwatch = addInternalAbort(signal, function () {
        __bridge.send("socket.close", { id: id });
        fail(signalSt.reason);
      });
    }
  }

  // A throw inside an executor rejects its promise; nothing is sent then.
  function connect(options) {
    return new Promise_(function (resolve, reject) {
      if (typeof options !== "object" || options === null) throw new TypeError_("connect requires { host, port }");
      const host = options.host;
      if (typeof host !== "string" || host.length === 0) throw new TypeError_("host must be a non-empty string");
      const port = options.port;
      if (typeof port !== "number" || port !== mathFloor(port) || port < 1 || port > 65535) {
        throw new TypeError_("port must be an integer from 1 to 65535");
      }
      const tls = options.tls;
      const secure =
        tls === undefined || tls === null || tls === false ? null : tlsOptions(tls === true ? {} : tls, false);
      openSocket(
        options,
        "socket.connect",
        function (id, timeout) {
          return plain({ id: id, host: usv(host), port: port, tls: secure, timeout: timeout });
        },
        true,
        resolve,
        reject
      );
    });
  }

  // An app of this computer that Baton knows by name; where it listens is Baton's business.
  function connectIpc(app, options) {
    return new Promise_(function (resolve, reject) {
      if (typeof app !== "string" || app.length === 0) throw new TypeError_("app must be a non-empty string");
      if (options === undefined || options === null) options = {};
      else if (typeof options !== "object") throw new TypeError_("connect options must be an object");
      openSocket(
        options,
        "ipc.connect",
        function (id, timeout) {
          return { id: id, app: usv(app), timeout: timeout };
        },
        false,
        resolve,
        reject
      );
    });
  }

  function makeSocket(id, tls) {
    let closed = false;
    let ended = false;
    // `read` has given null.
    let over = false;
    // What rejects the `read` and the `startTls` under way.
    let reading = null;
    let upgrading = null;
    // Why a write failed: what follows a lost piece must not be sent.
    let failure = null;
    // Calls of `write` and `end` in order; the first is under way while `sending`.
    const writes = [];
    let sending = false;

    function requireOpen() {
      if (closed) throw new Error_(SOCKET_CLOSED);
      if (upgrading) throw new Error_(texts.tlsStarting);
    }
    function requireWritable() {
      requireOpen();
      if (failure !== null) throw new Error_(failure);
    }

    function read() {
      return new Promise_(function (resolve, reject) {
        requireOpen();
        if (reading) throw new Error_(texts.alreadyReading);
        if (over) {
          resolve(null);
          return;
        }
        reading = reject;
        // After `close` the answer is for nobody.
        __bridge.request(
          "socket.read",
          { id: id },
          function (data) {
            if (reading !== reject) return;
            reading = null;
            try {
              if (data === null) {
                over = true;
                resolve(null);
              } else {
                resolve(__host.base64Decode(data.base64));
              }
            } catch (err) {
              reject(err);
            }
          },
          function (err) {
            if (reading !== reject) return;
            reading = null;
            reject(err);
          }
        );
      });
    }

    // Rejects all calls of `write` and `end` that wait.
    function dropWrites(message) {
      while (writes.length > 0) reflectApply(arrShift, writes, []).reject(new Error_(message));
    }

    // Sends the next piece, unless one is under way.
    function pump() {
      while (!sending && writes.length > 0) {
        const op = writes[0];
        let method = "socket.end";
        let params = { id: id };
        let length = 0;
        if (op.sent < op.size) {
          length = op.size - op.sent < WRITE_PIECE ? op.size - op.sent : WRITE_PIECE;
          method = "socket.write";
          try {
            params.base64 = __host.base64Encode(new Uint8Array_(op.buffer, op.sent, length));
          } catch (err) {
            failure = texts.notSent;
            reflectApply(arrShift, writes, []).reject(err);
            dropWrites(failure);
            return;
          }
        } else if (!op.end) {
          reflectApply(arrShift, writes, []);
          op.resolve();
          continue;
        }
        sending = true;
        __bridge.request(
          method,
          params,
          function () {
            if (closed) return;
            sending = false;
            op.sent += length;
            op.end = false;
            pump();
          },
          function (err) {
            if (closed) return;
            sending = false;
            failure = err.message;
            reflectApply(arrShift, writes, []).reject(err);
            dropWrites(failure);
          }
        );
      }
    }

    function write(data) {
      return new Promise_(function (resolve, reject) {
        requireWritable();
        if (ended) throw new Error_(texts.writeEnded);
        const bytes = dataToBytes(data);
        const buffer = reflectApply(taBufferGet, bytes, []);
        const size = reflectApply(taByteLengthGet, bytes, []);
        reflectApply(arrPush, writes, [
          { buffer: buffer, size: size, sent: 0, end: false, resolve: resolve, reject: reject },
        ]);
        pump();
      });
    }

    function end() {
      return new Promise_(function (resolve, reject) {
        requireWritable();
        // Another call only waits for the first.
        reflectApply(arrPush, writes, [
          { buffer: null, size: 0, sent: 0, end: !ended, resolve: resolve, reject: reject },
        ]);
        ended = true;
        pump();
      });
    }

    function startTls(options) {
      return new Promise_(function (resolve, reject) {
        const tls = tlsOptions(options === undefined || options === null ? {} : options, true);
        requireWritable();
        if (reading || writes.length > 0) throw new Error_(texts.tlsBusy);
        upgrading = reject;
        __bridge.request(
          "socket.startTls",
          plain({
            id: id,
            servername: tls.servername,
            verify: tls.verify,
            ca: tls.ca,
            cert: tls.cert,
            key: tls.key,
            alpn: tls.alpn,
            wrap: tls.wrap,
          }),
          function () {
            if (upgrading !== reject) return;
            upgrading = null;
            resolve();
          },
          function (err) {
            if (upgrading !== reject) return;
            upgrading = null;
            reject(err);
          }
        );
      });
    }

    function close() {
      if (closed) return;
      closed = true;
      openSockets--;
      __bridge.send("socket.close", { id: id });
      if (reading) reading(new Error_(SOCKET_CLOSED));
      if (upgrading) upgrading(new Error_(SOCKET_CLOSED));
      reading = null;
      upgrading = null;
      dropWrites(SOCKET_CLOSED);
    }

    // Reads to the end; a loop left before that closes the socket.
    async function* chunks() {
      let done = false;
      try {
        for (;;) {
          const chunk = await read();
          if (chunk === null) {
            done = true;
            return;
          }
          yield chunk;
        }
      } finally {
        if (!done) close();
      }
    }

    const socket = {
      read: read,
      write: write,
      startTls: startTls,
      end: end,
      close: close,
      get closed() {
        return closed;
      },
      [symAsyncIterator]: chunks,
    };
    // A local app's connection has no TLS to start.
    if (!tls) delete socket.startTls;
    return freeze(socket);
  }

  // ---------- DNS (`baton.dns`) ----------

  let nextDnsId = 1;

  function resolveDns(type, name, options) {
    return new Promise_(function (resolve, reject) {
      if (typeof name !== "string" || name.length === 0) {
        throw new TypeError_("name must be a non-empty string");
      }
      let opts = options;
      if (opts === undefined || opts === null) {
        opts = {};
      } else if (typeof opts !== "object") {
        throw new TypeError_("options must be an object");
      }
      let timeout = opts.timeout;
      if (timeout === undefined || timeout === null) {
        timeout = null;
      } else if (typeof timeout !== "number" || !isFinite_(timeout) || timeout < 0) {
        throw new TypeError_("timeout must be a non-negative finite number");
      } else {
        timeout = mathFloor(timeout);
      }
      const signal = opts.signal;
      let signalSt = null;
      if (signal !== undefined && signal !== null) {
        signalSt = getSlot(signalState, signal);
        if (!signalSt) throw new TypeError_("signal must be an AbortSignal");
        if (signalSt.aborted) {
          reject(signalSt.reason);
          return;
        }
      }

      const id = nextDnsId++;
      const paramsJson = jsonStringify(plain({ id: id, name: usv(name), type: type, timeout: timeout }));

      let settled = false;
      let started = false;
      let unwatch = null;

      function settle() {
        if (settled) return false;
        settled = true;
        if (unwatch) unwatch();
        return true;
      }

      const cancelQueued = __bridge.enqueueDns(
        paramsJson,
        function (data) {
          if (settle()) resolve(data);
        },
        function (err) {
          if (settle()) reject(err);
        },
        function () {
          started = true;
        }
      );
      if (cancelQueued === null) {
        reject(new Error_(texts.tooManyDns));
        return;
      }
      if (signalSt && !settled) {
        unwatch = addInternalAbort(signal, function () {
          if (!settle()) return;
          if (started) __bridge.abortDns(id);
          else cancelQueued();
          reject(signalSt.reason);
        });
      }
    });
  }

  function resolveSrv(name, options) {
    return resolveDns("SRV", name, options);
  }

  function resolveTxt(name, options) {
    return resolveDns("TXT", name, options);
  }

  // ---------- saving files (`baton.files.saveAs`) ----------

  const MAX_SAVES = 4;
  let nextSaveId = 1;
  let openSaves = 0;

  function saveAs(options) {
    return new Promise_(function (resolve, reject) {
      if (typeof options !== "object" || options === null) {
        throw new TypeError_("saveAs requires { name }");
      }
      const name = options.name;
      if (typeof name !== "string" || name.length === 0) {
        throw new TypeError_("name must be a non-empty string");
      }
      if (openSaves >= MAX_SAVES) throw new Error_(texts.tooManySaves);

      const id = nextSaveId++;
      openSaves++;
      __bridge.request(
        "files.saveAs",
        plain({ id: id, name: usv(name) }),
        function (data) {
          if (data === null) {
            openSaves--;
            resolve(null);
            return;
          }
          resolve(makeSaveFile(id, data.name));
        },
        function (err) {
          openSaves--;
          reject(err);
        }
      );
    });
  }

  function makeSaveFile(id, name) {
    let closed = false;
    let aborted = false;
    let abortPromise = null;
    let released = false;
    let failure = null;
    const writes = [];
    let sending = false;

    function release() {
      if (!released) {
        released = true;
        openSaves--;
      }
    }

    function dropWrites(message) {
      while (writes.length > 0) reflectApply(arrShift, writes, []).reject(new Error_(message));
    }

    function pump() {
      while (!sending && writes.length > 0) {
        if (aborted) return;
        const op = writes[0];
        let method = "files.saveClose";
        let params = plain({ id: id });
        let length = 0;
        if (op.sent < op.size) {
          length = op.size - op.sent < WRITE_PIECE ? op.size - op.sent : WRITE_PIECE;
          method = "files.saveWrite";
          try {
            params.base64 = __host.base64Encode(new Uint8Array_(op.buffer, op.sent, length));
          } catch (err) {
            failure = texts.notSent;
            release();
            reflectApply(arrShift, writes, []).reject(err);
            dropWrites(failure);
            return;
          }
        } else if (!op.close) {
          reflectApply(arrShift, writes, []);
          op.resolve();
          continue;
        }
        sending = true;
        __bridge.request(
          method,
          params,
          function () {
            if (aborted) return;
            sending = false;
            op.sent += length;
            if (op.close && op.sent >= op.size) {
              release();
              reflectApply(arrShift, writes, []);
              op.resolve();
              return;
            }
            pump();
          },
          function (err) {
            if (aborted) return;
            sending = false;
            failure = err.message;
            release();
            reflectApply(arrShift, writes, []).reject(err);
            dropWrites(failure);
          }
        );
      }
    }

    function write(data) {
      return new Promise_(function (resolve, reject) {
        if (failure !== null) throw new Error_(failure);
        if (closed || aborted) throw new Error_(texts.saveClosed);
        const bytes = dataToBytes(data);
        const buffer = reflectApply(taBufferGet, bytes, []);
        const size = reflectApply(taByteLengthGet, bytes, []);
        reflectApply(arrPush, writes, [
          { buffer: buffer, size: size, sent: 0, close: false, resolve: resolve, reject: reject },
        ]);
        pump();
      });
    }

    function close() {
      return new Promise_(function (resolve, reject) {
        if (failure !== null) throw new Error_(failure);
        if (closed || aborted) throw new Error_(texts.saveClosed);
        closed = true;
        reflectApply(arrPush, writes, [
          { buffer: null, size: 0, sent: 0, close: true, resolve: resolve, reject: reject },
        ]);
        pump();
      });
    }

    function abort() {
      if (abortPromise) return abortPromise;
      aborted = true;
      if (released) {
        abortPromise = reflectApply(promiseResolve, Promise_, [undefined]);
        return abortPromise;
      }
      dropWrites(texts.saveAborted);
      abortPromise = new Promise_(function (resolve) {
        __bridge.request(
          "files.saveAbort",
          plain({ id: id }),
          function () {
            release();
            resolve();
          },
          function () {
            release();
            resolve();
          }
        );
      });
      return abortPromise;
    }

    return freeze({
      name: name,
      write: write,
      close: close,
      abort: abort,
      get closed() {
        return closed || aborted;
      },
    });
  }

  // ---------- SQLite databases (`baton.sqlite`) ----------

  const MAX_DATABASES = 8;
  // 1 running on the database thread + 16 waiting in its queue.
  const MAX_SQLITE_IN_FLIGHT = 17;
  const SQLITE_I64_MIN = BigInt_("-9223372036854775808");
  const SQLITE_I64_MAX = BigInt_("9223372036854775807");

  let nextDatabaseId = 1;
  let nextSqliteReqId = 1;
  let openDatabases = 0;

  function encodeSqliteParam(value) {
    if (value === null) return null;
    const kind = typeof value;
    if (kind === "boolean") return value ? 1 : 0;
    if (kind === "string") return usv(value);
    if (kind === "number") {
      if (isNaN_(value)) return null;
      if (!isFinite_(value)) return plain({ f: value > 0 ? "inf" : "-inf" });
      return value;
    }
    if (kind === "bigint") {
      if (value < SQLITE_I64_MIN || value > SQLITE_I64_MAX) {
        throw new RangeError_("BigInt parameter must fit in a 64-bit signed integer");
      }
      return plain({ i: String_(value) });
    }
    const bytes = viewToUint8(value);
    if (bytes !== null) return plain({ b: __host.base64Encode(bytes) });
    throw new TypeError_("Unsupported SQLite parameter value");
  }

  function encodeSqliteParams(params) {
    if (params === undefined || params === null) return null;
    if (isArray(params)) {
      const out = [];
      for (let i = 0; i < params.length; i++) {
        reflectApply(arrPush, out, [encodeSqliteParam(params[i])]);
      }
      return plain(out);
    }
    if (typeof params === "object" && !isArrayBuffer(params) && !isView(params)) {
      const keys = objectKeys(params);
      const out = objectCreate(null);
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        out[usv(key)] = encodeSqliteParam(params[key]);
      }
      return out;
    }
    throw new TypeError_("params must be an array or an object");
  }

  function decodeSqliteValue(val) {
    if (val === null || typeof val !== "object") return val;
    if (hasKey(val, "i")) return BigInt_(val.i);
    if (hasKey(val, "b")) return __host.base64Decode(val.b);
    if (hasKey(val, "f")) {
      if (val.f === "inf") return Infinity;
      if (val.f === "-inf") return -Infinity;
      return NaN;
    }
    return val;
  }

  function decodeSqliteResult(data) {
    const columns = [];
    const rawCols = data.columns;
    for (let i = 0; i < rawCols.length; i++) {
      reflectApply(arrPush, columns, [{ name: rawCols[i].name, type: rawCols[i].type }]);
    }
    const rows = [];
    const rawRows = data.rows;
    for (let i = 0; i < rawRows.length; i++) {
      const rawRow = rawRows[i];
      const row = [];
      for (let j = 0; j < rawRow.length; j++) {
        reflectApply(arrPush, row, [decodeSqliteValue(rawRow[j])]);
      }
      reflectApply(arrPush, rows, [row]);
    }
    return {
      columns: columns,
      rows: rows,
      more: Boolean_(data.more),
      changes: data.changes,
      lastInsertRowid: decodeSqliteValue(data.lastInsertRowid),
    };
  }

  function sqliteTimeout(value) {
    if (value === undefined || value === null) return null;
    if (typeof value !== "number" || !isFinite_(value) || value < 0) {
      throw new TypeError_("timeout must be a non-negative finite number");
    }
    return mathFloor(value);
  }

  function sqliteLimit(value) {
    if (value === undefined || value === null) return null;
    if (typeof value !== "number" || !isFinite_(value)) {
      throw new TypeError_("limit must be a finite number");
    }
    return mathFloor(value);
  }

  function sqliteSignal(value) {
    if (value === undefined || value === null) return null;
    const st = getSlot(signalState, value);
    if (!st) throw new TypeError_("signal must be an AbortSignal");
    return [value, st];
  }

  function openSqlite(options) {
    return new Promise_(function (resolve, reject) {
      if (typeof options !== "object" || options === null) throw new TypeError_("open requires { path } or { file }");
      const path = optionalString(options.path, "path");
      const file = optionalString(options.file, "file");
      if (!path === !file) throw new TypeError_("open requires either path or file");
      const write = options.write === undefined ? false : options.write;
      if (typeof write !== "boolean") throw new TypeError_("write must be a boolean");
      const create = options.create === undefined ? false : options.create;
      if (typeof create !== "boolean") throw new TypeError_("create must be a boolean");
      if (create && !write) throw new TypeError_("create requires write: true");
      if (openDatabases >= MAX_DATABASES) throw new Error_(texts.tooManyDatabases);

      const id = nextDatabaseId++;
      openDatabases++;
      __bridge.request(
        "sqlite.open",
        plain({ id: id, path: path, file: file, write: write, create: create }),
        function () {
          resolve(makeDatabase(id));
        },
        function (err) {
          openDatabases--;
          reject(err);
        }
      );
    });
  }

  function pickSqlite(options) {
    return new Promise_(function (resolve, reject) {
      if (options === undefined || options === null) options = {};
      else if (typeof options !== "object") throw new TypeError_("pick options must be an object");
      const write = options.write === undefined ? false : options.write;
      if (typeof write !== "boolean") throw new TypeError_("write must be a boolean");
      const create = options.create === undefined ? false : options.create;
      if (typeof create !== "boolean") throw new TypeError_("create must be a boolean");
      if (create && !write) throw new TypeError_("create requires write: true");
      __bridge.request("sqlite.pick", plain({ write: write, create: create }), resolve, reject);
    });
  }

  function makeDatabase(id) {
    let closing = null;
    let inFlight = 0;

    function runOp(method, buildParams, decode, options) {
      return new Promise_(function (resolve, reject) {
        if (closing !== null) throw new Error_(texts.sqliteClosed);
        const opts = options === undefined || options === null ? {} : options;
        if (typeof opts !== "object") throw new TypeError_("options must be an object");
        const timeout = sqliteTimeout(opts.timeout);
        const sig = sqliteSignal(opts.signal);
        const req = nextSqliteReqId++;
        const params = buildParams(req, opts, timeout);
        if (sig && sig[1].aborted) {
          reject(sig[1].reason);
          return;
        }
        if (inFlight >= MAX_SQLITE_IN_FLIGHT) throw new Error_(texts.tooManyQueries);

        inFlight++;
        let settled = false;
        let unwatch = null;
        function done() {
          if (settled) return false;
          settled = true;
          inFlight--;
          if (unwatch) unwatch();
          return true;
        }
        __bridge.request(
          method,
          params,
          function (data) {
            if (!done()) return;
            try {
              resolve(decode ? decode(data) : undefined);
            } catch (err) {
              reject(err);
            }
          },
          function (err) {
            if (!done()) return;
            reject(err);
          }
        );
        if (sig && !settled) {
          unwatch = addInternalAbort(sig[0], function () {
            if (!done()) return;
            __bridge.send("sqlite.cancel", plain({ id: id, req: req }));
            reject(sig[1].reason);
          });
        }
      });
    }

    function query(sql, params, options) {
      return runOp(
        "sqlite.query",
        function (req, opts, timeout) {
          if (typeof sql !== "string") throw new TypeError_("sql must be a string");
          const limit = sqliteLimit(opts.limit);
          const encoded = encodeSqliteParams(params);
          return plain({ id: id, req: req, sql: usv(sql), params: encoded, limit: limit, timeout: timeout });
        },
        decodeSqliteResult,
        options
      );
    }

    function exec(sql, options) {
      return runOp(
        "sqlite.exec",
        function (req, _opts, timeout) {
          if (typeof sql !== "string") throw new TypeError_("sql must be a string");
          return plain({ id: id, req: req, sql: usv(sql), timeout: timeout });
        },
        null,
        options
      );
    }

    function close() {
      if (closing !== null) return closing;
      openDatabases--;
      closing = new Promise_(function (resolve, reject) {
        __bridge.request(
          "sqlite.close",
          plain({ id: id }),
          function () {
            resolve();
          },
          reject
        );
      });
      return closing;
    }

    return freeze({
      query: query,
      exec: exec,
      close: close,
      get closed() {
        return closing !== null;
      },
    });
  }

  // ---------- local web servers (`baton.server`) ----------

  const MAX_SERVERS = 4;
  const MAX_ANSWER_BYTES = 5 * 1024 * 1024;
  // An answer with more would not surely fit in one message, and Baton would never get it.
  const MAX_ANSWER_HEADERS = 64 * 1024;

  let nextServerId = 1;
  let openServers = 0;
  // The `fetch` of each open server by its number, `null` for one that only has files.
  const serverHandlers = objectCreate(null);

  function filesOption(value) {
    if (value === undefined || value === null) return null;
    if (typeof value === "string") return { dir: usv(value), fallback: null };
    if (typeof value !== "object") throw new TypeError_("files must be a string or { dir, fallback }");
    const dir = value.dir;
    if (typeof dir !== "string") throw new TypeError_("files.dir must be a string");
    return { dir: usv(dir), fallback: optionalString(value.fallback, "files.fallback") };
  }

  function startServer(options) {
    return new Promise_(function (resolve, reject) {
      if (typeof options !== "object" || options === null) throw new TypeError_("start requires { files } or { fetch }");
      let port = options.port;
      if (port === undefined || port === null) {
        port = null;
      } else if (typeof port !== "number" || port !== mathFloor(port) || port < 1024 || port > 65535) {
        throw new TypeError_("port must be an integer from 1024 to 65535");
      }
      const files = filesOption(options.files);
      let handler = options.fetch;
      if (handler === undefined) handler = null;
      if (handler !== null && typeof handler !== "function") throw new TypeError_("fetch must be a function");
      if (files === null && handler === null) throw new TypeError_("start requires files or fetch");
      if (openServers >= MAX_SERVERS) throw new Error_(texts.tooManyServers);

      const id = nextServerId++;
      openServers++;
      // Before asking: a request may be handled before the answer to `server.start` is.
      serverHandlers[id] = handler;
      __bridge.request(
        "server.start",
        { id: id, port: port, files: files, fetch: handler !== null },
        function (data) {
          resolve(makeServer(id, data.port));
        },
        function (err) {
          delete serverHandlers[id];
          openServers--;
          reject(err);
        }
      );
    });
  }

  function makeServer(id, port) {
    // The promise of the first `close`.
    let closing = null;
    function close() {
      if (closing) return closing;
      delete serverHandlers[id];
      openServers--;
      closing = new Promise_(function (resolve, reject) {
        __bridge.request(
          "server.close",
          { id: id },
          function () {
            resolve();
          },
          reject
        );
      });
      return closing;
    }
    return freeze({
      url: "http://127.0.0.1:" + port,
      port: port,
      close: close,
      get closed() {
        return closing !== null;
      },
    });
  }

  // What came over the network, as it is: the constructor's checks are for what a script writes.
  function incomingRequest(data) {
    const headers = new Headers();
    const hSt = getSlot(headersState, headers);
    for (let i = 0; i < data.headers.length; i++) {
      appendHeaderRaw(hSt, toLower(data.headers[i][0]), data.headers[i][1]);
    }
    let body = null;
    if (data.body !== null) {
      body = hasKey(data.body, "text")
        ? { kind: "text", text: data.body.text }
        : { kind: "base64", base64: data.body.base64 };
    }
    return new Request(REQUEST_TOKEN, {
      url: data.url,
      method: data.method,
      headers: headers,
      redirect: "follow",
      signal: createSignal(),
      body: body,
      bodyUsed: false,
    });
  }

  // A script's `toJSON` on a prototype must not rewrite the answer.
  function plain(value) {
    value.toJSON = undefined;
    return value;
  }

  // What `server.respond` carries for what `fetch` gave; throws for what can't be sent.
  function wireResponse(response) {
    if (response === null || response === undefined) return null;
    const st = getSlot(responseState, response);
    if (!st) throw new TypeError_(texts.notResponse);
    if (st.type === "error") throw new TypeError_(texts.errorResponse);
    if (st.bodyUsed) throw new TypeError_(texts.bodyUsed);

    const headers = sortedHeaderEntries(getSlot(headersState, st.headers));
    let size = st.statusText.length;
    for (let i = 0; i < headers.length; i++) {
      size += headers[i][0].length + headers[i][1].length;
      plain(headers[i]);
    }
    if (size > MAX_ANSWER_HEADERS) throw new RangeError_(texts.headersTooLarge);

    let body = st.body;
    let wireBody = null;
    if (body !== null) {
      st.bodyUsed = true;
      st.body = null;
      if (body.kind === "text" && body.text.length <= MAX_PLAIN_TEXT) {
        wireBody = plain({ text: body.text });
      } else {
        const bytes = bodyBytes(body);
        if (reflectApply(taByteLengthGet, bytes, []) > MAX_ANSWER_BYTES) {
          throw new RangeError_(texts.bodyTooLarge);
        }
        wireBody = plain({ base64: __host.base64Encode(bytes) });
      }
    }
    return plain({ status: st.status, statusText: st.statusText, headers: plain(headers), body: wireBody });
  }

  // The event `server.request`: each is answered exactly once.
  async function serveRequest(data) {
    const request = data.request;
    let answer;
    try {
      // None for a server that was closed meanwhile.
      const handler = serverHandlers[data.server];
      const response = handler ? await handler(incomingRequest(data)) : null;
      answer = plain({ request: request, response: wireResponse(response) });
    } catch (err) {
      __bridge.reportError(err);
      answer = plain({ request: request, error: true });
    }
    __bridge.send("server.respond", answer);
  }

  // What `ui.openUrl` takes, as text.
  function urlText(value) {
    if (typeof value === "string") return usv(value);
    const st = getSlot(urlState, value);
    if (!st) throw new TypeError_("url must be a string or URL");
    return st.parts[0];
  }

  __bridge.connect = connect;
  __bridge.pickPem = pickPem;
  __bridge.connectIpc = connectIpc;
  __bridge.resolveSrv = resolveSrv;
  __bridge.resolveTxt = resolveTxt;
  __bridge.saveAs = saveAs;
  __bridge.openSqlite = openSqlite;
  __bridge.pickSqlite = pickSqlite;
  __bridge.startServer = startServer;
  __bridge.serveRequest = serveRequest;
  __bridge.urlText = urlText;

  // ---------- Expose globals (writable, configurable, enumerable like setTimeout) ----------

  const globals = [
    ["fetch", fetch],
    ["Headers", Headers],
    ["Request", Request],
    ["Response", Response],
    ["AbortController", AbortController],
    ["AbortSignal", AbortSignal],
    ["DOMException", DOMException],
    ["URL", URL],
    ["URLSearchParams", URLSearchParams],
    ["TextEncoder", TextEncoder],
    ["TextDecoder", TextDecoder],
    ["atob", atob],
    ["btoa", btoa],
  ];

  for (let i = 0; i < globals.length; i++) {
    defineProperty(globalThis, globals[i][0], {
      value: globals[i][1],
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
})
