// Setup file for Vitest (see the `test` block in vite.config.ts). It runs before
// each test file. It registers happy-dom as the global DOM, so that component
// tests can render React. Pure-function tests do not use the DOM and run as
// before.
import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { setImmediate } from "node:timers";
import { afterEach, vi } from "vitest";

GlobalRegistrator.register();

// happy-dom fires selectionchange inside Selection updates. That re-enters
// ProseMirror before it has finished writing the selection. Browsers queue
// one event per document, even when the selection changes several times.
const dispatch = document.dispatchEvent.bind(document);
let selectionChangePending = false;
document.dispatchEvent = (event) => {
  // happy-dom calls dispatchEvent again for each phase of the same event.
  if (event.type !== "selectionchange" || event.eventPhase !== Event.NONE) return dispatch(event);
  if (!selectionChangePending) {
    selectionChangePending = true;
    setImmediate(() => {
      selectionChangePending = false;
      dispatch(event);
    });
  }
  return true;
};

// happy-dom has no visual lines. Leave the cursor in place when ProseMirror
// probes a line boundary so it falls back to the requested DOM position.
if (!("modify" in Selection.prototype)) {
  Object.defineProperty(Selection.prototype, "modify", {
    value(action: string, direction: string, unit: string) {
      if (action !== "move" || unit !== "lineboundary") {
        throw new Error(`Unsupported Selection.modify: ${action} ${direction} ${unit}`);
      }
    },
  });
}

// happy-dom has no InputEvent.getTargetRanges. The editor (react-prosemirror)
// reads it on each `beforeinput`; an empty list means "at the selection",
// which is what a browser reports for plain typing.
if (!("getTargetRanges" in InputEvent.prototype)) {
  Object.defineProperty(InputEvent.prototype, "getTargetRanges", {
    value: () => [],
  });
}

// Testing Library moves fake timers in `waitFor` and after each user-event
// action only when a `jest` global exists. Vitest gives no `jest` global, so
// these calls wait for a fake timer that never runs. This object gives
// Testing Library the one function that it calls.
(globalThis as { jest?: unknown }).jest = {
  advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms),
};

// React reads this flag to allow act() in a test environment.
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Import after the DOM exists: Testing Library reads `document` when it loads.
const { cleanup, prettyDOM } = await import("@testing-library/react");
// The configuration object of the DOM library: the React library gives only
// a copy.
const { getConfig } = await import("@testing-library/dom");

// The limit of `waitFor` and `findBy`. With real timers, the limit only stops
// a test that hangs: a loaded CI runner can make a page render take many
// seconds, and the default limit of 1 s then fails a test that is correct.
// With fake timers, `waitFor` moves the fake clock itself (see the `jest`
// object above), so a long limit would let a wait pass after a component
// timer that the test must not reach. Thus fake timers keep the default.
Object.defineProperty(getConfig(), "asyncUtilTimeout", {
  configurable: true,
  enumerable: true,
  get: () => (vi.isFakeTimers() ? 1000 : 30_000),
});
const { clearMocks } = await import("@tauri-apps/api/mocks");

// A failed expect prints the value it received. For a happy-dom node, the
// message must show the markup and the text of the node. Without this method,
// Vitest prints only the empty tag (for example `<p></p>`). A printer that
// goes through each property of the node to the document takes seconds on a
// large page: a `waitFor` check that fails then blocks the timers, and the
// test times out.
Object.defineProperty(Node.prototype, Symbol.for("nodejs.util.inspect.custom"), {
  configurable: true,
  value(this: Node) {
    if (this instanceof Element || this instanceof Document) {
      return prettyDOM(this, 2000, { highlight: false }) || this.nodeName;
    }
    return `${this.nodeName} ${JSON.stringify(this.textContent)}`;
  },
});

afterEach(async () => {
  cleanup();
  // An event listener that a component registers can still be in progress
  // when the component unmounts. Its unlisten then runs on a later microtask
  // and needs the mocked IPC. The mocked IPC uses only microtasks, so all of
  // these calls are complete when the next task starts. Real timers make
  // sure that this task runs when a test left fake timers on.
  vi.useRealTimers();
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  clearMocks();
});
