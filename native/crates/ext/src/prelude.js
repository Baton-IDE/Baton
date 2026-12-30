(function (__host) {
  "use strict";

  // Capture primordials before any extension script executes so scripts mutating
  // built-ins (JSON, Promise, Array.prototype, Map.prototype, ...) cannot break the host bridge.
  const Object_ = Object;
  const Array_ = Array;
  const Promise_ = Promise;
  const Map_ = Map;
  const Set_ = Set;
  const Error_ = Error;
  const TypeError_ = TypeError;
  const String_ = String;
  const Number_ = Number;
  const Boolean_ = Boolean;
  const Math_ = Math;
  const JSON_ = JSON;
  const Reflect_ = Reflect;

  const defineProperty = Object_.defineProperty;
  const freeze = Object_.freeze;
  const objectKeys = Object_.keys;
  const isArray = Array_.isArray;
  const jsonStringify = JSON_.stringify;
  const jsonParse = JSON_.parse;
  const reflectApply = Reflect_.apply;
  const isFinite_ = Number_.isFinite;
  const mathFloor = Math_.floor;
  const mathMax = Math_.max;
  const mathMin = Math_.min;

  const mapGet = Map_.prototype.get;
  const mapSet = Map_.prototype.set;
  const mapDelete = Map_.prototype.delete;

  const setAdd = Set_.prototype.add;
  const setDelete = Set_.prototype.delete;
  const setHas = Set_.prototype.has;
  const setForEach = Set_.prototype.forEach;

  const promiseThen = Promise_.prototype.then;
  const promiseResolve = Promise_.resolve;

  const arrPush = Array_.prototype.push;
  const arrJoin = Array_.prototype.join;
  const strSlice = String_.prototype.slice;

  // What Baton says, in the user's language.
  const texts = __host.texts;

  const MAX_LOG_CHARS = 4000;
  const MAX_TIMER_MS = 2147483647;
  // What Baton does at the same time for one extension (`MAX_ACCESS` / `MAX_HTTP` / `MAX_DNS` in the bridge).
  const MAX_ACCESS = 8;
  const MAX_HTTP = 6;
  const MAX_DNS = 4;
  const MAX_DNS_WAITING = 64;

  const views = new Map_();
  const commands = new Map_();
  const decorators = new Map_();
  const completers = new Map_();
  const pendingRequests = new Map_();
  const timers = new Map_();
  const workspaceListeners = new Set_();
  const fileListeners = new Set_();
  const editorListeners = new Set_();
  const closeListeners = new Set_();
  const settingsListeners = new Set_();

  // The language of Baton's own texts; another one needs a restart.
  const language = __host.language;

  let currentFolder = __host.initialFolder() ?? null;
  let nextTimerId = 1;
  // The value of every setting by its id.
  let settings = readSettings(__host.initialSettings);

  // A map, so that an id such as "constructor" finds only a setting.
  function readSettings(json) {
    const values = jsonParse(json);
    const ids = objectKeys(values);
    const table = new Map_();
    for (let i = 0; i < ids.length; i++) {
      reflectApply(mapSet, table, [ids[i], values[ids[i]]]);
    }
    return table;
  }

  function safeToString(val) {
    try {
      return String_(val);
    } catch (_) {
      return "[unprintable]";
    }
  }

  function safeJsonStringify(val) {
    try {
      const s = jsonStringify(val);
      if (s !== undefined) return s;
    } catch (_) {
      // Fall through to cycle/BigInt-safe serializer.
    }
    const seen = new Set_();
    try {
      const s = jsonStringify(val, function (_key, value) {
        if (typeof value === "bigint") {
          return String_(value) + "n";
        }
        if (typeof value === "object" && value !== null) {
          if (reflectApply(setHas, seen, [value])) {
            return "[Circular]";
          }
          reflectApply(setAdd, seen, [value]);
        }
        return value;
      });
      return s === undefined ? safeToString(val) : s;
    } catch (_) {
      return safeToString(val);
    }
  }

  function formatArg(val) {
    if (typeof val === "string") return val;
    if (val === undefined) return "undefined";
    if (val === null) return "null";
    const t = typeof val;
    if (t === "boolean" || t === "number" || t === "bigint" || t === "symbol") {
      return safeToString(val);
    }
    if (t === "function") {
      const name = val.name ? ": " + safeToString(val.name) : "";
      return "[Function" + name + "]";
    }
    if (val instanceof Error_) {
      const pair = extractError(val);
      return pair[1] || pair[0];
    }
    return safeJsonStringify(val);
  }

  function isOomError(err) {
    if (err === null || (typeof err !== "object" && typeof err !== "function")) return false;
    try {
      return err.name === "InternalError" && err.message === "out of memory";
    } catch (_) {
      return false;
    }
  }

  function extractError(err) {
    if (err !== null && (typeof err === "object" || typeof err === "function")) {
      let name = "";
      let message = "";
      let stack = "";
      try {
        if (err.name !== undefined && err.name !== null) {
          name = safeToString(err.name);
        }
      } catch (_) {}
      try {
        if (err.message !== undefined && err.message !== null) {
          message = safeToString(err.message);
        }
      } catch (_) {}
      try {
        if (typeof err.stack === "string") {
          stack = err.stack;
        }
      } catch (_) {}
      const msg = message || (name || safeToString(err));
      let fullStack = "";
      if (stack) {
        const header = name ? (message ? name + ": " + message : name) : msg;
        fullStack = header ? header + "\n" + stack : stack;
      }
      return [msg, fullStack];
    }
    return [safeToString(err), ""];
  }

  function emitLog(level, argsLike) {
    const parts = [];
    for (let i = 0; i < argsLike.length; i++) {
      reflectApply(arrPush, parts, [formatArg(argsLike[i])]);
    }
    let text = reflectApply(arrJoin, parts, [" "]);
    if (text.length > MAX_LOG_CHARS) {
      text = reflectApply(strSlice, text, [0, MAX_LOG_CHARS]);
    }
    __host.log(level, text);
  }

  function makeRejected(err) {
    return new Promise_(function (_resolve, reject) {
      reject(err);
    });
  }

  function sendRequest(method, params) {
    let paramsJson;
    try {
      paramsJson = jsonStringify(params);
      if (paramsJson === undefined) paramsJson = "null";
    } catch (err) {
      return makeRejected(err);
    }
    return new Promise_(function (resolve, reject) {
      const id = __host.sendRequest(method, paramsJson);
      if (!id) {
        reject(new Error_(texts.noRequest));
        return;
      }
      reflectApply(mapSet, pendingRequests, [id, [resolve, reject]]);
    });
  }

  function makeLane(limit, maxWaiting) {
    const waiting = new Map_();
    let running = 0;
    let queued = 0;
    let added = 0;
    let started = 0;

    function pump() {
      while (running < limit && started < added) {
        const number = started++;
        const next = reflectApply(mapGet, waiting, [number]);
        if (!next) continue;
        reflectApply(mapDelete, waiting, [number]);
        queued--;
        const id = __host.sendRequest(next[0], next[1]);
        if (!id) {
          next[3](new Error_(texts.noRequest));
          continue;
        }
        running++;
        reflectApply(mapSet, pendingRequests, [id, [next[2], next[3], lane]]);
        if (next[4]) next[4](id);
      }
    }

    const lane = {
      enqueue: function (method, paramsJson, resolve, reject, onStart) {
        if (maxWaiting !== undefined && running >= limit && queued >= maxWaiting) {
          return null;
        }
        const number = added++;
        reflectApply(mapSet, waiting, [number, [method, paramsJson, resolve, reject, onStart]]);
        queued++;
        pump();
        return function () {
          if (reflectApply(mapDelete, waiting, [number])) {
            queued--;
            return true;
          }
          return false;
        };
      },
      release: function () {
        running--;
        pump();
      },
    };
    return lane;
  }

  const accessLane = makeLane(MAX_ACCESS);
  const httpLane = makeLane(MAX_HTTP);
  const dnsLane = makeLane(MAX_DNS, MAX_DNS_WAITING);

  // Like `sendRequest`, for files, Git and history: any number may be asked for, and they start in that order.
  function sendAccess(method, params) {
    let paramsJson;
    try {
      paramsJson = jsonStringify(params);
    } catch (err) {
      return makeRejected(err);
    }
    return new Promise_(function (resolve, reject) {
      accessLane.enqueue(method, paramsJson, resolve, reject, null);
    });
  }

  function settlePromiseOrValue(value, onOk, onErr) {
    if (value instanceof Promise_) {
      reflectApply(promiseThen, value, [onOk, onErr]);
      return;
    }
    if (value !== null && (typeof value === "object" || typeof value === "function")) {
      let thenFn;
      try {
        thenFn = value.then;
      } catch (err) {
        onErr(err);
        return;
      }
      if (typeof thenFn === "function") {
        let settled = false;
        try {
          reflectApply(thenFn, value, [
            function (v) {
              if (!settled) {
                settled = true;
                onOk(v);
              }
            },
            function (e) {
              if (!settled) {
                settled = true;
                onErr(e);
              }
            },
          ]);
        } catch (err) {
          if (!settled) {
            settled = true;
            onErr(err);
          }
        }
        return;
      }
    }
    onOk(value);
  }

  // ---------- console ----------

  const consoleObj = freeze({
    log: function () {
      emitLog("info", arguments);
    },
    info: function () {
      emitLog("info", arguments);
    },
    debug: function () {
      emitLog("info", arguments);
    },
    warn: function () {
      emitLog("warn", arguments);
    },
    error: function () {
      emitLog("error", arguments);
    },
  });

  // ---------- timers & microtasks ----------

  function scheduleTimer(repeat, fn, ms, argsLike) {
    if (typeof fn !== "function") {
      throw new TypeError_("Timer callback must be a function");
    }
    const extra = [];
    for (let i = 2; i < argsLike.length; i++) {
      reflectApply(arrPush, extra, [argsLike[i]]);
    }
    let delay = Number_(ms);
    if (!isFinite_(delay) || delay < 0) delay = 0;
    delay = mathMin(mathMax(0, mathFloor(delay)), MAX_TIMER_MS);

    const id = nextTimerId++;
    if (!__host.setTimer(id, delay, repeat)) {
      throw new Error_(texts.timerLimit);
    }
    reflectApply(mapSet, timers, [id, [fn, extra, repeat]]);
    return id;
  }

  function cancelTimer(id) {
    const num = Number_(id);
    if (!isFinite_(num)) return;
    reflectApply(mapDelete, timers, [num]);
    __host.clearTimer(num);
  }

  function setTimeoutFn(fn, ms) {
    return scheduleTimer(false, fn, ms, arguments);
  }

  function setIntervalFn(fn, ms) {
    return scheduleTimer(true, fn, ms, arguments);
  }

  function queueMicrotaskFn(fn) {
    if (typeof fn !== "function") {
      throw new TypeError_("queueMicrotask callback must be a function");
    }
    const resolved = reflectApply(promiseResolve, Promise_, [undefined]);
    reflectApply(promiseThen, resolved, [
      function () {
        fn();
      },
      undefined,
    ]);
  }

  // Arguments are checked while the params are built: a wrong one rejects and nothing is sent.
  function sendChecked(method, build, send) {
    let params;
    try {
      params = build();
    } catch (err) {
      return makeRejected(err);
    }
    return (send || sendAccess)(method, params);
  }

  function text(value, name) {
    if (typeof value !== "string") throw new TypeError_(name + " must be a string");
    return value;
  }

  function optionalText(value, name) {
    return value === undefined || value === null ? null : text(value, name);
  }

  function optionalNumber(value, name) {
    if (value === undefined || value === null) return null;
    if (typeof value !== "number") throw new TypeError_(name + " must be a number");
    return value;
  }

  function options(value) {
    if (value === undefined || value === null) return {};
    if (typeof value !== "object") throw new TypeError_("options must be an object");
    return value;
  }

  // ---------- listeners ----------

  function makeOnChange(listeners, name) {
    return function (fn) {
      if (typeof fn !== "function") {
        throw new TypeError_(name + " listener must be a function");
      }
      reflectApply(setAdd, listeners, [fn]);
      return function () {
        reflectApply(setDelete, listeners, [fn]);
      };
    };
  }

  function notify(listeners, args) {
    const snapshot = [];
    reflectApply(setForEach, listeners, [
      function (fn) {
        reflectApply(arrPush, snapshot, [fn]);
      },
    ]);
    for (let i = 0; i < snapshot.length; i++) {
      try {
        reflectApply(snapshot[i], undefined, args);
      } catch (err) {
        if (isOomError(err)) {
          __host.oom();
          return;
        }
        const pair = extractError(err);
        __host.log("error", pair[1] || pair[0]);
      }
    }
  }

  // ---------- baton API ----------

  function makeStorage(scope) {
    return freeze({
      get: function (key) {
        if (typeof key !== "string") {
          return makeRejected(new TypeError_("storage key must be a string"));
        }
        return sendRequest("storage.get", { scope: scope, key: key });
      },
      set: function (key, value) {
        if (typeof key !== "string") {
          return makeRejected(new TypeError_("storage key must be a string"));
        }
        return sendRequest("storage.set", {
          scope: scope,
          key: key,
          value: value === undefined ? null : value,
        });
      },
      delete: function (key) {
        if (typeof key !== "string") {
          return makeRejected(new TypeError_("storage key must be a string"));
        }
        return sendRequest("storage.delete", { scope: scope, key: key });
      },
      keys: function () {
        return sendRequest("storage.keys", { scope: scope });
      },
    });
  }

  const workspaceStorage = makeStorage("workspace");
  const globalStorageBase = makeStorage("global");
  const storageObj = freeze({
    get: globalStorageBase.get,
    set: globalStorageBase.set,
    delete: globalStorageBase.delete,
    keys: globalStorageBase.keys,
    workspace: workspaceStorage,
  });

  const workspaceObj = {};
  defineProperty(workspaceObj, "name", {
    get: function () {
      return currentFolder;
    },
    enumerable: true,
    configurable: false,
  });
  defineProperty(workspaceObj, "onChange", {
    value: makeOnChange(workspaceListeners, "workspace.onChange"),
    writable: false,
    enumerable: true,
    configurable: false,
  });
  freeze(workspaceObj);

  const viewsObj = freeze({
    provide: function (id, fn) {
      if (typeof id !== "string" || id.length === 0) {
        throw new TypeError_("view id must be a non-empty string");
      }
      if (typeof fn !== "function") {
        throw new TypeError_("view provider must be a function");
      }
      reflectApply(mapSet, views, [id, fn]);
    },
    refresh: function (id, key) {
      if (typeof id !== "string" || id.length === 0) {
        return makeRejected(new TypeError_("view id must be a non-empty string"));
      }
      return sendRequest("views.refresh", {
        view: id,
        key: key === undefined ? null : key,
      });
    },
    open: function (opts) {
      if (opts === null || typeof opts !== "object" || typeof opts.view !== "string" || opts.view.length === 0) {
        return makeRejected(new TypeError_("views.open requires { view }"));
      }
      return sendRequest("views.open", {
        view: opts.view,
        key: opts.key === undefined || opts.key === null ? "" : String_(opts.key),
        title: opts.title === undefined ? null : opts.title,
        params: opts.params === undefined ? null : opts.params,
      });
    },
    complete: function (id, fn) {
      if (typeof id !== "string" || id.length === 0) {
        throw new TypeError_("completer id must be a non-empty string");
      }
      if (typeof fn !== "function") {
        throw new TypeError_("completer must be a function");
      }
      reflectApply(mapSet, completers, [id, fn]);
      return function () {
        if (reflectApply(mapGet, completers, [id]) === fn) {
          reflectApply(mapDelete, completers, [id]);
        }
      };
    },
    onClose: makeOnChange(closeListeners, "views.onClose"),
  });

  const commandsObj = freeze({
    on: function (id, fn) {
      if (typeof id !== "string" || id.length === 0) {
        throw new TypeError_("command id must be a non-empty string");
      }
      if (typeof fn !== "function") {
        throw new TypeError_("command handler must be a function");
      }
      reflectApply(mapSet, commands, [id, fn]);
      return function () {
        if (reflectApply(mapGet, commands, [id]) === fn) {
          reflectApply(mapDelete, commands, [id]);
        }
      };
    },
    run: function (id, args) {
      if (typeof id !== "string" || id.length === 0) {
        return makeRejected(new TypeError_("command id must be a non-empty string"));
      }
      const fn = reflectApply(mapGet, commands, [id]);
      if (typeof fn !== "function") {
        return makeRejected(new Error_("Unknown command: " + id));
      }
      return new Promise_(function (resolve, reject) {
        let out;
        try {
          out = fn(args, { values: {}, selections: {} });
        } catch (err) {
          reject(err);
          return;
        }
        settlePromiseOrValue(out, resolve, reject);
      });
    },
  });

  const settingsObj = freeze({
    get: function (id) {
      return reflectApply(mapGet, settings, [id]);
    },
    set: function (id, value) {
      return sendChecked(
        "settings.set",
        function () {
          const kind = typeof value;
          // NaN and Infinity would be sent as null, which means the default.
          if (value !== null && kind !== "boolean" && kind !== "string" && !isFinite_(value)) {
            throw new TypeError_("value must be a boolean, a number, a string or null");
          }
          return { id: text(id, "id"), value: value };
        },
        sendRequest
      );
    },
    onChange: makeOnChange(settingsListeners, "settings.onChange"),
  });

  const uiObj = freeze({
    toast: function (text, opts) {
      const tone = opts !== null && typeof opts === "object" && opts.tone !== undefined ? opts.tone : "normal";
      return sendRequest("ui.toast", {
        text: String_(text),
        tone: tone,
      });
    },
    confirm: function (opts) {
      const o = opts !== null && typeof opts === "object" ? opts : {};
      return sendRequest("ui.confirm", {
        title: o.title === undefined ? "" : String_(o.title),
        text: o.text === undefined ? "" : String_(o.text),
        ok: o.ok === undefined || o.ok === null ? null : String_(o.ok),
        danger: Boolean_(o.danger),
      });
    },
    input: function (opts) {
      const o = opts !== null && typeof opts === "object" ? opts : {};
      return sendRequest("ui.input", {
        title: o.title === undefined ? "" : String_(o.title),
        value: o.value === undefined || o.value === null ? "" : String_(o.value),
        placeholder: o.placeholder === undefined || o.placeholder === null ? "" : String_(o.placeholder),
      });
    },
    openUrl: function (url) {
      return sendChecked(
        "ui.openUrl",
        function () {
          return { url: webBridge.urlText(url) };
        },
        sendRequest
      );
    },
  });

  const editorObj = freeze({
    open: function (path, opts) {
      if (typeof path !== "string" || path.length === 0) {
        return makeRejected(new TypeError_("editor.open requires a path string"));
      }
      let line = null;
      if (opts !== null && typeof opts === "object" && opts.line !== undefined && opts.line !== null) {
        line = Number_(opts.line);
      }
      return sendRequest("editor.open", {
        path: path,
        line: line,
      });
    },
    active: function () {
      return sendRequest("editor.active", {});
    },
    onChange: makeOnChange(editorListeners, "editor.onChange"),
    decorate: function (id, fn) {
      if (typeof id !== "string" || id.length === 0) {
        throw new TypeError_("decorator id must be a non-empty string");
      }
      if (typeof fn !== "function") {
        throw new TypeError_("decorator must be a function");
      }
      reflectApply(mapSet, decorators, [id, fn]);
      return function () {
        if (reflectApply(mapGet, decorators, [id]) === fn) {
          reflectApply(mapDelete, decorators, [id]);
        }
      };
    },
    refreshDecorations: function (id) {
      const one = id ?? null;
      if (one !== null && typeof one !== "string") {
        return makeRejected(new TypeError_("decorator id must be a string"));
      }
      return sendRequest("editor.decorations.refresh", { id: one });
    },
  });

  const filesObj = freeze({
    read: function (path) {
      return sendChecked("files.read", function () {
        return { path: text(path, "path") };
      });
    },
    list: function (opts) {
      return sendChecked("files.list", function () {
        const o = options(opts);
        return { glob: optionalText(o.glob, "glob"), limit: optionalNumber(o.limit, "limit") };
      });
    },
    search: function (opts) {
      return sendChecked("files.search", function () {
        const o = options(opts);
        return {
          query: text(o.query, "query"),
          regex: Boolean_(o.regex),
          matchCase: Boolean_(o.matchCase),
          wholeWord: Boolean_(o.wholeWord),
          glob: optionalText(o.glob, "glob"),
          limit: optionalNumber(o.limit, "limit"),
        };
      });
    },
    stat: function (path) {
      return sendChecked("files.stat", function () {
        return { path: text(path, "path") };
      });
    },
    write: function (path, content) {
      return sendChecked("files.write", function () {
        return { path: text(path, "path"), text: text(content, "text") };
      });
    },
    rename: function (from, to) {
      return sendChecked("files.rename", function () {
        return { from: text(from, "from"), to: text(to, "to") };
      });
    },
    trash: function (path) {
      return sendChecked("files.trash", function () {
        return { path: text(path, "path") };
      });
    },
    saveAs: function (opts) {
      return webBridge.saveAs(opts);
    },
    onChange: makeOnChange(fileListeners, "files.onChange"),
  });

  const gitObj = freeze({
    status: function () {
      return sendAccess("git.status", {});
    },
    log: function (opts) {
      return sendChecked("git.log", function () {
        const o = options(opts);
        return { skip: optionalNumber(o.skip, "skip"), limit: optionalNumber(o.limit, "limit") };
      });
    },
    commitFiles: function (hash) {
      return sendChecked("git.commitFiles", function () {
        return { hash: text(hash, "hash") };
      });
    },
    diff: function (path, opts) {
      return sendChecked("git.diff", function () {
        const o = options(opts);
        return { path: text(path, "path"), staged: Boolean_(o.staged), commit: optionalText(o.commit, "commit") };
      });
    },
  });

  const historyObj = freeze({
    list: function (opts) {
      return sendChecked("history.list", function () {
        return { limit: optionalNumber(options(opts).limit, "limit") };
      });
    },
  });

  const secretsObj = freeze({
    ask: function (opts) {
      return sendChecked(
        "secrets.ask",
        function () {
          const o = options(opts);
          return {
            name: text(o.name, "name"),
            title: optionalText(o.title, "title"),
            origin: optionalText(o.origin, "origin"),
          };
        },
        sendRequest
      );
    },
    set: function (name, value, opts) {
      return sendChecked(
        "secrets.set",
        function () {
          const o = options(opts);
          return {
            name: text(name, "name"),
            value: text(value, "value"),
            origin: optionalText(o.origin, "origin"),
          };
        },
        sendRequest
      );
    },
    has: function (name) {
      return sendChecked(
        "secrets.has",
        function () {
          return { name: text(name, "name") };
        },
        sendRequest
      );
    },
    delete: function (name) {
      return sendChecked(
        "secrets.delete",
        function () {
          return { name: text(name, "name") };
        },
        sendRequest
      );
    },
    keys: function () {
      return sendRequest("secrets.keys", {});
    },
    get: function (name) {
      return sendChecked(
        "secrets.get",
        function () {
          return { name: text(name, "name") };
        },
        sendRequest
      );
    },
  });

  // SQLite databases are in `web.js`, beside the bytes and signals they need; it sets `webBridge.openSqlite` and `webBridge.pickSqlite`.
  const sqliteObj = freeze({
    open: function (opts) {
      return webBridge.openSqlite(opts);
    },
    pick: function (opts) {
      return webBridge.pickSqlite(opts);
    },
  });

  // Sockets are in `web.js`, beside the bytes and signals they need; it sets `webBridge.connect` and `webBridge.pickPem`.
  const socketObj = freeze({
    connect: function (opts) {
      return webBridge.connect(opts);
    },
    pickPem: function () {
      return webBridge.pickPem();
    },
  });

  // DNS lookups are in `web.js`, beside sockets; it sets `webBridge.resolveSrv` and `webBridge.resolveTxt`.
  const dnsObj = freeze({
    resolveSrv: function (name, opts) {
      return webBridge.resolveSrv(name, opts);
    },
    resolveTxt: function (name, opts) {
      return webBridge.resolveTxt(name, opts);
    },
  });

  // Local apps are reached the same way; it sets `webBridge.connectIpc`.
  const ipcObj = freeze({
    connect: function (app, opts) {
      return webBridge.connectIpc(app, opts);
    },
  });

  // Web servers are there too; it sets `webBridge.startServer` and `webBridge.serveRequest`.
  const serverObj = freeze({
    start: function (opts) {
      return webBridge.startServer(opts);
    },
  });

  const batonObj = freeze({
    api: 1,
    language: language,
    workspace: workspaceObj,
    views: viewsObj,
    commands: commandsObj,
    storage: storageObj,
    settings: settingsObj,
    ui: uiObj,
    editor: editorObj,
    files: filesObj,
    sqlite: sqliteObj,
    git: gitObj,
    history: historyObj,
    secrets: secretsObj,
    socket: socketObj,
    dns: dnsObj,
    ipc: ipcObj,
    server: serverObj,
  });

  // Expose frozen `baton` and globals; internal dispatch stays hidden in the return value.
  defineProperty(globalThis, "baton", {
    value: batonObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
  defineProperty(globalThis, "console", {
    value: consoleObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
  defineProperty(globalThis, "setTimeout", {
    value: setTimeoutFn,
    writable: true,
    enumerable: true,
    configurable: true,
  });
  defineProperty(globalThis, "clearTimeout", {
    value: cancelTimer,
    writable: true,
    enumerable: true,
    configurable: true,
  });
  defineProperty(globalThis, "setInterval", {
    value: setIntervalFn,
    writable: true,
    enumerable: true,
    configurable: true,
  });
  defineProperty(globalThis, "clearInterval", {
    value: cancelTimer,
    writable: true,
    enumerable: true,
    configurable: true,
  });
  defineProperty(globalThis, "queueMicrotask", {
    value: queueMicrotaskFn,
    writable: true,
    enumerable: true,
    configurable: true,
  });

  // ---------- internal host callbacks (never attached to globalThis) ----------

  function onCall(callId, kind, name, key, payloadJson, fromJson) {
    let fn;
    let arg;
    let parsed;
    let from;
    try {
      parsed = jsonParse(payloadJson);
      from = jsonParse(fromJson);
    } catch (err) {
      const pair = extractError(err);
      __host.finishCall(callId, false, pair[0], pair[1]);
      return;
    }

    if (kind === "view") {
      fn = reflectApply(mapGet, views, [name]);
      if (typeof fn !== "function") {
        __host.finishCall(callId, false, "Unknown view: " + name, "");
        return;
      }
      arg = { key: key, params: parsed };
    } else if (kind === "decorate") {
      fn = reflectApply(mapGet, decorators, [name]);
      if (typeof fn !== "function") {
        __host.finishCall(callId, false, "Unknown decorator: " + name, "");
        return;
      }
      arg = parsed;
    } else if (kind === "complete") {
      fn = reflectApply(mapGet, completers, [name]);
      if (typeof fn !== "function") {
        __host.finishCall(callId, false, "Unknown completer: " + name, "");
        return;
      }
      arg = parsed;
    } else {
      fn = reflectApply(mapGet, commands, [name]);
      if (typeof fn !== "function") {
        __host.finishCall(callId, false, "Unknown command: " + name, "");
        return;
      }
      arg = parsed;
    }

    let result;
    try {
      result = kind === "command" ? fn(arg, from) : fn(arg);
    } catch (err) {
      if (isOomError(err)) {
        __host.oom();
        return;
      }
      const pair = extractError(err);
      __host.finishCall(callId, false, pair[0], pair[1]);
      return;
    }

    settlePromiseOrValue(
      result,
      function (value) {
        let outJson;
        try {
          outJson = value === undefined ? "null" : jsonStringify(value);
          if (outJson === undefined) outJson = "null";
        } catch (err) {
          if (isOomError(err)) {
            __host.oom();
            return;
          }
          const pair = extractError(err);
          __host.finishCall(callId, false, pair[0], pair[1]);
          return;
        }
        __host.finishCall(callId, true, outJson, "");
      },
      function (err) {
        if (isOomError(err)) {
          __host.oom();
          return;
        }
        const pair = extractError(err);
        __host.finishCall(callId, false, pair[0], pair[1]);
      }
    );
  }

  function onReply(reqId, ok, payloadOrErr) {
    const entry = reflectApply(mapGet, pendingRequests, [reqId]);
    if (!entry) return;
    reflectApply(mapDelete, pendingRequests, [reqId]);
    if (entry[2]) {
      entry[2].release();
    }
    if (ok) {
      let parsed;
      try {
        parsed = jsonParse(payloadOrErr);
      } catch (err) {
        entry[1](err);
        return;
      }
      entry[0](parsed);
    } else {
      entry[1](new Error_(payloadOrErr));
    }
  }

  function onFolder(nameOrNull) {
    currentFolder = nameOrNull ?? null;
    notify(workspaceListeners, [currentFolder]);
  }

  function onEvent(name, dataJson) {
    if (name === "files.changed") {
      notify(fileListeners, []);
    } else if (name === "editor.changed") {
      notify(editorListeners, [jsonParse(dataJson)]);
    } else if (name === "settings.changed") {
      settings = readSettings(dataJson);
      notify(settingsListeners, []);
    } else if (name === "view.closed") {
      const tab = jsonParse(dataJson);
      notify(closeListeners, [{ view: tab.view, key: tab.key, params: tab.params }, { values: tab.values }]);
    } else if (name === "server.request") {
      webBridge.serveRequest(jsonParse(dataJson));
    }
  }

  function onTimer(timerId) {
    const entry = reflectApply(mapGet, timers, [timerId]);
    if (!entry) return;
    const fn = entry[0];
    const args = entry[1];
    const repeat = entry[2];
    if (!repeat) {
      reflectApply(mapDelete, timers, [timerId]);
    }
    try {
      reflectApply(fn, undefined, isArray(args) ? args : []);
    } catch (err) {
      if (isOomError(err)) {
        __host.oom();
        return;
      }
      const pair = extractError(err);
      __host.log("error", pair[1] || pair[0]);
    }
  }

  const webBridge = {
    enqueueHttp: function (paramsJson, resolve, reject, onStart) {
      return httpLane.enqueue("http.fetch", paramsJson, resolve, reject, onStart);
    },
    sendAbort: function (fetchId) {
      __host.sendRequest("http.abort", jsonStringify({ id: fetchId }));
    },
    enqueueDns: function (paramsJson, resolve, reject, onStart) {
      return dnsLane.enqueue("dns.resolve", paramsJson, resolve, reject, onStart);
    },
    abortDns: function (dnsId) {
      __host.sendRequest("dns.abort", jsonStringify({ id: dnsId, toJSON: undefined }));
    },
    // With callbacks: no promise in between, whose `then` a script could change.
    request: function (method, params, onOk, onErr) {
      const id = __host.sendRequest(method, jsonStringify(params));
      if (id) reflectApply(mapSet, pendingRequests, [id, [onOk, onErr]]);
      else onErr(new Error_(texts.noRequest));
    },
    // For what the answer doesn't matter.
    send: function (method, params) {
      __host.sendRequest(method, jsonStringify(params));
    },
    setTimeout: setTimeoutFn,
    clearTimeout: cancelTimer,
    reportError: function (err) {
      if (isOomError(err)) {
        __host.oom();
        return;
      }
      const pair = extractError(err);
      __host.log("error", pair[1] || pair[0]);
    },
  };

  return {
    onCall: onCall,
    onReply: onReply,
    onFolder: onFolder,
    onEvent: onEvent,
    onTimer: onTimer,
    webBridge: webBridge,
  };
})
