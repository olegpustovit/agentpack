(catalog) => {
  const {
    __cell_start: startCall, __cell_list: discover, __cell_timer: startTimer, __cell_clear: clearTimer,
    __cell_finish: finish, __cell_text: write, __cell_image: writeImage,
    __cell_store: save, __cell_load: read, __cell_yield: yieldOutput, __cell_exit: exit,
  } = globalThis;
  for (const key of Object.keys(globalThis)) {
    if (key.startsWith("__cell_")) delete globalThis[key];
  }

  // The qjs binding invokes a hidden C proxy via .call. Keep script code
  // from replacing that method and intercepting its internal arguments.
  Object.defineProperty(Function.prototype, "call", { writable: false, configurable: false });
  const {parse, stringify} = JSON;
  const {String: toString, Error: ScriptError, TypeError: ScriptTypeError, Number: toNumber} = globalThis;
  const {min, max, floor} = Math;
  const withResolvers = Promise.withResolvers.bind(Promise);
  const pending = new Map(), timers = new Map();
  const addCall = pending.set.bind(pending), getCall = pending.get.bind(pending), delCall = pending.delete.bind(pending);
  const addTimer = timers.set.bind(timers), getTimer = timers.get.bind(timers), delTimer = timers.delete.bind(timers);
  const encode = (value) => stringify(value) ?? "null";
  const encodeOutput = (value) => stringify(value, (_, item) => item instanceof ScriptError ? toString(item) : item);
  const fail = (error) => {
    try {
      finish(true, toString(error), typeof error?.stack === "string" ? error.stack : "");
    } catch {
      finish(true, "Script threw a value that could not be formatted", "");
    }
  };

  const tools = Object.create(null);
  const {entries, freeze} = Object;
  const {ownKeys} = Reflect;
  const makeTool = (name) => (input) => {
    const promise = withResolvers();
    const id = startCall(name, input === undefined ? "{}" : encode(input));
    addCall(id, promise);
    return promise.promise;
  };
  const available = [];
  const register = (name, description) => {
    tools[name] = makeTool(name);
    available.push(freeze({name, description}));
  };
  for (const [name, description] of entries(parse(catalog))) register(name, description);
  let discovered = false;
  const listTools = () => {
    if (!discovered) {
      for (const [name, description] of entries(parse(discover()))) register(name, description);
      discovered = true;
      freeze(available);
    }
    return available;
  };
  // A direct call only opens its own server. Enumerating tools asks for the catalog.
  const toolProxy = new Proxy(tools, {
    get(target, name) {
      return target[name] ?? (typeof name === "string" && name.startsWith("mcp__") ? makeTool(name) : undefined);
    },
    ownKeys(target) {
      listTools();
      return ownKeys(target);
    },
  });
  Object.defineProperty(globalThis, "ALL_TOOLS", { enumerable: true, get: listTools });
  const text = (value) => {
    if (value instanceof ScriptError) value = toString(value);
    write(typeof value === "string", encodeOutput(value) ?? "null");
  };
  // answers waits for tasks from run_helper or send_message, so a script needs no polling loop of its own.
  const {tasks: listTasks, wait: awaitTasks} = tools;
  const answers = async (ids) => {
    if (!listTasks || !awaitTasks) throw new ScriptTypeError("answers needs the tasks and wait tools");
    ids = [...ids].map((id) => toString(id?.task_id ?? id));
    for (;;) {
      const rows = (await listTasks({})).tasks ?? [];
      const found = ids.map((id) => rows.find((row) => row.task_id === id));
      const pending = ids.filter((id, i) => !found[i] || found[i].state === "submitted" || found[i].state === "working");
      if (pending.length === 0) return found.map(({task_id, state, result}) => ({task_id, state, result}));
      await awaitTasks({task_ids: pending});
    }
  };
  Object.assign(globalThis, {
    tools: toolProxy, text, answers,
    image: (value) => {
      if (typeof value?.image_url !== "string" || value.image_url.includes("\0")) {
        throw new ScriptTypeError("image expects a base64 data URL in image_url");
      }
      writeImage(value.image_url);
    },
    notify: (value) => { text(value); yieldOutput(); },
    store: (key, value) => save(stringify(toString(key)), encode(value)),
    load: (key) => parse(read(stringify(toString(key)))),
    yield_control: () => yieldOutput(), exit: () => exit(),
    setTimeout: (callback, delay, ...args) => {
      if (typeof callback !== "function") return;
      const ms = min(1800000, max(0, floor(toNumber(delay) || 0)));
      const id = startTimer(ms);
      addTimer(id, () => callback(...args));
      return id;
    },
    clearTimeout: (id) => {
      if (typeof id === "number" && delTimer(id)) clearTimer(id);
    },
  });
  return {
    start: async (main) => {
      try {
        finish(false, encodeOutput(await main()) ?? "");
      } catch (error) {
        fail(error);
      }
    },
    resume: (id, timer, data) => {
      if (timer) {
        const callback = getTimer(id);
        delTimer(id);
        try { callback(); } catch (error) { fail(error); }
        return;
      }
      const {resolve, reject} = getCall(id);
      delCall(id);
      const [error, payload] = parse(data);
      try {
        if (error) {
          const callError = new ScriptError(error);
          callError.stack = ""; // A rejected tool response has no source location in the script.
          reject(callError);
          return;
        }
        resolve(parse(payload || "null"));
      } catch (error) {
        reject(error);
      }
    },
  };
}
