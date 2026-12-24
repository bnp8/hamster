import test from "node:test";
import assert from "node:assert/strict";
import { startAgentConversation } from "./agent-conversation-poll.mjs";
import { agentMessages, mergeAgentHistory, eventKey, agentStreamStart, STOPPED_TURN } from "./agent-events.ts";
import { isAccessRefusal, userMessage } from "./api-errors.mjs";
import { agentFailureReason } from "./agent-delivery.mjs";

function createHarness({ hidden = false, conversationResponse = { events: [] } } = {}) {
  let isHidden = hidden;
  let intervalCallback = null;
  let intervalCleared = false;
  const visibilityListeners = new Set();
  const requests = [];
  const streams = [];
  // Every stream the page opened, as a server sees them: a stream ends when the server ends it or
  // the page lets it go, and only an agent that runs sends the blank heartbeat of a quiet stream.
  const opened = [];
  let agentRuns = true;
  let clock = 0;
  const published = [];

  const nextResponse = typeof conversationResponse === "function"
    ? conversationResponse
    : () => conversationResponse;

  const controller = startAgentConversation({
    id: "conv-1",
    request: async (url) => {
      requests.push(url);
      return nextResponse(requests.length);
    },
    consumeNdjson: (url, onEvent, signal, onContact) => {
      streams.push(url);
      return new Promise((resolve, reject) => {
        const stream = { open: true, onEvent, onContact };
        const close = (settle, value) => {
          stream.open = false;
          settle(value);
        };
        stream.end = () => close(resolve);
        signal.addEventListener("abort", () => close(reject, signal.reason));
        opened.push(stream);
        onContact?.();
      });
    },
    now: () => clock,
    mergeAgentHistory,
    agentMessages,
    eventKey,
    agentStreamStart,
    agentFailureReason,
    stoppedTurn: STOPPED_TURN,
    isAccessRefusal,
    userMessage,
    onMessages: (messages) => published.push(messages),
    onLoaded: () => {},
    onBefore: () => {},
    onFailedTurn: () => {},
    onRefusal: () => {},
    isHidden: () => isHidden,
    addVisibilityListener: (fn) => visibilityListeners.add(fn),
    removeVisibilityListener: (fn) => visibilityListeners.delete(fn),
    setIntervalFn: (fn) => {
      intervalCallback = fn;
      return 1;
    },
    clearIntervalFn: () => {
      intervalCleared = true;
    },
  });

  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

  return {
    controller,
    requests,
    streams,
    published,
    flush,
    tick: () => intervalCallback?.(),
    /** `seconds` of an open, visible page: the timer fires every 3 s, and a quiet stream of an
     * agent that runs brings a heartbeat every 10 s. */
    wait: async (seconds) => {
      for (let passed = 3; passed <= seconds; passed += 3) {
        const beat = Math.floor(clock / 10_000);
        clock += 3_000;
        if (agentRuns && Math.floor(clock / 10_000) > beat) {
          for (const stream of opened) if (stream.open) stream.onContact?.();
        }
        intervalCallback?.();
        await flush();
      }
    },
    /** What the page's repeated read says about the agent, as the hook passes it on. */
    setAgent: (agent) => controller.setAgent?.(agent),
    setHidden: (next) => {
      isHidden = next;
      for (const fn of visibilityListeners) fn();
    },
    /** An event on the newest stream, or on the one opened as number `at`. */
    emitStreamEvent: (event, at = opened.length - 1) => opened[at]?.onEvent(event),
    endStream: (at = opened.length - 1) => opened[at]?.end(),
    /** The workspace stops: its streams bring nothing more, and nothing ends them. */
    stopAgent: () => { agentRuns = false; },
    startAgent: () => { agentRuns = true; },
    get openStreams() { return opened.filter((stream) => stream.open).length; },
    get intervalCleared() { return intervalCleared; },
    get visibilityListenerCount() { return visibilityListeners.size; },
  };
}

test("useAgentConversation pauses 3s polling while streaming and resumes after stream disconnect", async () => {
  const harness = createHarness({
    conversationResponse: (call) => ({
      events: [],
      agentSessionId: call === 1 ? "sess-1" : null,
    }),
  });
  await harness.flush();
  assert.equal(harness.requests.length, 1, "initial snapshot read runs once");

  // While streaming is active, 3s interval ticks must not poll.
  harness.tick();
  harness.tick();
  await harness.flush();
  assert.equal(harness.requests.length, 1, "no polling while NDJSON stream is active");

  // Stream disconnects: fallback polling resumes on next interval tick.
  harness.endStream();
  await harness.flush();
  harness.tick();
  await harness.flush();
  assert.equal(harness.requests.length, 2, "polling resumes after stream disconnect");

  harness.controller.stop();
  assert.equal(harness.intervalCleared, true);
  assert.equal(harness.visibilityListenerCount, 0);
});

test("useAgentConversation pauses 3s polling while document.hidden and resumes on visibilitychange", async () => {
  const harness = createHarness({ hidden: true });
  await harness.flush();
  assert.equal(harness.requests.length, 1, "initial snapshot read runs once");

  // Hidden tab: interval ticks do not poll.
  harness.tick();
  harness.tick();
  await harness.flush();
  assert.equal(harness.requests.length, 1, "no polling while document.hidden is true");

  // Tab becomes visible: immediately polls to catch up, and interval resumes.
  harness.setHidden(false);
  await harness.flush();
  assert.equal(harness.requests.length, 2, "polls immediately on visibilitychange to visible");

  harness.tick();
  await harness.flush();
  assert.equal(harness.requests.length, 3, "interval polling resumes while visible");

  harness.controller.stop();
});

test("useAgentConversation does not poll on visibilitychange while actively streaming", async () => {
  const harness = createHarness({
    hidden: true,
    conversationResponse: { events: [], agentSessionId: "sess-1" },
  });
  await harness.flush();
  assert.equal(harness.requests.length, 1);

  harness.setHidden(false);
  await harness.flush();
  assert.equal(harness.requests.length, 1, "visibilitychange does not poll while streaming");

  harness.controller.stop();
});

test("useAgentConversation appends streamed deltas incrementally and deduplicates repeated events", async () => {
  const harness = createHarness({
    conversationResponse: {
      agentSessionId: "sess-1",
      events: [
        { type: "session.started", data: { sessionId: "sess-1" }, meta: { id: "e1" } },
        { type: "message.received", data: { turnId: "t1", message: "Hi" }, meta: { id: "e2" } },
      ],
    },
  });
  await harness.flush();
  const initialUserMessage = harness.published.at(-1)[0];
  assert.equal(initialUserMessage.text, "Hi");

  harness.emitStreamEvent({ type: "message.appended", data: { turnId: "t1", stepIndex: 0, messageDelta: "Hello" }, meta: { id: "e3" } });
  const afterFirstDelta = harness.published.at(-1);
  harness.emitStreamEvent({ type: "message.appended", data: { turnId: "t1", stepIndex: 0, messageDelta: " world" }, meta: { id: "e4" } });
  // Duplicate event id is ignored.
  harness.emitStreamEvent({ type: "message.appended", data: { turnId: "t1", stepIndex: 0, messageDelta: " world" }, meta: { id: "e4" } });

  const latest = harness.published.at(-1);
  assert.equal(latest.length, 2);
  assert.equal(latest[0], afterFirstDelta[0], "unchanged earlier message preserves reference across streamed deltas");
  assert.equal(latest[1].text, "Hello world");

  harness.controller.stop();
});

const answer = { type: "message.completed", data: { turnId: "t1", stepIndex: 0, message: "The old names stay." }, meta: { id: "e1" } };
const late = { type: "message.completed", data: { turnId: "t2", stepIndex: 0, message: "One more thing." }, meta: { id: "e2" } };
const asleep = (storedThrough) => ({ id: "conv-1", live: false, storedThrough });
const awake = { id: "conv-1", live: true, storedThrough: null };
const texts = (harness) => harness.published.at(-1).map((message) => message.text);

test("an open page with a sleeping workspace reads the stored answer once and asks no more", async () => {
  const harness = createHarness({
    conversationResponse: { agentSessionId: "sess-1", events: [answer], agent: asleep("1.0") },
  });
  await harness.flush();
  harness.setAgent(asleep("1.0"));
  await harness.wait(120);
  assert.deepEqual(harness.requests, ["/api/v1/conversations/conv-1"], "one read in two minutes");
  assert.deepEqual(harness.streams, [], "no stream is tried while nothing can answer it");
  assert.deepEqual(texts(harness), ["The old names stay."], "the answer stays on the page");

  harness.setHidden(true);
  harness.setHidden(false);
  await harness.flush();
  assert.equal(harness.requests.length, 1, "coming back to the tab does not repeat it either");
  harness.controller.stop();
});

test("an open page follows the workspace again when it wakes", async () => {
  let agent = asleep("1.0");
  const harness = createHarness({
    conversationResponse: () => ({ agentSessionId: "sess-1", events: [answer], agent }),
  });
  await harness.flush();
  harness.setAgent(agent);
  await harness.wait(30);
  assert.equal(harness.streams.length, 0);

  agent = awake;
  harness.setAgent(agent);
  await harness.flush();
  assert.equal(harness.requests.length, 2, "it reads at once, without a reload");
  assert.equal(harness.streams.length, 1, "and follows the agent");
  harness.emitStreamEvent(late);
  assert.deepEqual(texts(harness), ["The old names stay.", "One more thing."]);
  await harness.wait(30);
  assert.equal(harness.requests.length, 2, "the stream replaces the repeated read, as before");
  harness.controller.stop();
});

test("an open page reads once more when the workspace stored words before it slept", async () => {
  let agent = awake;
  let events = [answer];
  const harness = createHarness({
    conversationResponse: () => ({ agentSessionId: "sess-1", events, agent }),
  });
  await harness.flush();
  harness.setAgent(agent);
  assert.equal(harness.requests.length, 1);

  agent = asleep("1.1");
  events = [answer, late];
  harness.endStream();
  await harness.flush();
  harness.setAgent(agent);
  await harness.flush();
  await harness.wait(120);
  assert.equal(harness.requests.length, 2, "one read brings the last words");
  assert.equal(harness.streams.length, 1, "the ended stream is not tried again");
  assert.deepEqual(texts(harness), ["The old names stay.", "One more thing."]);

  agent = asleep("1.10");
  harness.setAgent(agent);
  await harness.flush();
  await harness.wait(30);
  assert.equal(harness.requests.length, 3, "words stored later are read once too");
  harness.controller.stop();
});

test("a page opened while the workspace was awake shows the answer that comes after it slept and woke", async () => {
  // Opened while awake: the page follows the agent.
  let agent = awake;
  const harness = createHarness({
    conversationResponse: () => ({ agentSessionId: "sess-1", events: [answer], agent }),
  });
  await harness.flush();
  harness.setAgent(agent);
  await harness.wait(57);
  assert.equal(harness.requests.length, 1);
  assert.equal(harness.streams.length, 1);

  // It falls asleep. Nothing ends the stream; only the repeated read says so.
  harness.stopAgent();
  agent = asleep("1.0");
  harness.setAgent(agent);
  await harness.flush();
  assert.equal(harness.openStreams, 0, "the page lets the silent stream go");
  await harness.wait(120);
  assert.equal(harness.requests.length, 2, "one read for the last words, then it rests");
  assert.equal(harness.streams.length, 1, "no stream is tried while the workspace sleeps");

  // Something from elsewhere wakes it.
  harness.startAgent();
  agent = awake;
  harness.setAgent(agent);
  await harness.flush();
  assert.equal(harness.requests.length, 3, "it reads at once, without a reload");
  assert.equal(harness.openStreams, 1, "and follows the agent again");

  // Chief answers.
  harness.emitStreamEvent(late);
  assert.deepEqual(texts(harness), ["The old names stay.", "One more thing."]);
  await harness.wait(30);
  assert.equal(harness.requests.length, 3, "the new stream replaces the repeated read");
  harness.controller.stop();
  assert.equal(harness.openStreams, 0, "closing the page closes its stream");
});

test("a page that is told nothing lets a stream go that has been silent for longer than its heartbeat", async () => {
  let events = [answer];
  const harness = createHarness({ conversationResponse: () => ({ agentSessionId: "sess-1", events }) });
  await harness.flush();
  await harness.wait(120);
  assert.equal(harness.requests.length, 1, "a quiet stream with its heartbeat is never repeated");
  assert.equal(harness.streams.length, 1);

  // Behind a proxy the workspace may stop, wake and answer without a word on the old stream.
  harness.stopAgent();
  await harness.wait(9);
  assert.equal(harness.requests.length, 1, "one missed heartbeat may be only late");
  events = [answer, late];
  await harness.wait(21);
  assert.equal(harness.requests.length, 2, "the page reads again");
  assert.deepEqual(texts(harness), ["The old names stay.", "One more thing."]);
  assert.equal(harness.streams.length, 2, "and opens a new stream");
  assert.equal(harness.openStreams, 1, "in place of the silent one");
  harness.controller.stop();
});

test("a page that was hidden does not wait for a stream that went silent meanwhile", async () => {
  const harness = createHarness({ conversationResponse: { agentSessionId: "sess-1", events: [answer] } });
  await harness.flush();
  harness.setHidden(true);
  harness.stopAgent();
  await harness.wait(60);
  assert.equal(harness.requests.length, 1, "a hidden page asks nothing");
  harness.setHidden(false);
  await harness.flush();
  assert.equal(harness.requests.length, 2, "coming back reads at once");
  assert.equal(harness.streams.length, 2);
  harness.controller.stop();
});

test("a stream the page let go changes nothing on the one that replaced it", async () => {
  let agent = awake;
  const harness = createHarness({
    conversationResponse: () => ({ agentSessionId: "sess-1", events: [answer], agent }),
  });
  await harness.flush();
  harness.setAgent(agent);
  agent = asleep("1.0");
  harness.setAgent(agent);
  agent = awake;
  harness.setAgent(agent);
  await harness.flush();
  await harness.wait(3);
  assert.equal(harness.openStreams, 1);

  const asked = harness.requests.length;
  harness.emitStreamEvent(late, 0);
  harness.endStream(0);
  await harness.flush();
  assert.deepEqual(texts(harness), ["The old names stay."], "its late words are not taken");
  await harness.wait(30);
  assert.equal(harness.requests.length, asked, "its end does not end the new one");
  assert.equal(harness.openStreams, 1);
  harness.controller.stop();
});

test("a page whose first read failed asks again while the workspace sleeps, and then rests", async () => {
  const harness = createHarness({
    conversationResponse: (call) => {
      if (call === 1) throw new Error("The network is away.");
      return { agentSessionId: "sess-1", events: [answer], agent: asleep("1.0") };
    },
  });
  await harness.flush();
  harness.setAgent(asleep("1.0"));
  await harness.wait(120);
  assert.equal(harness.requests.length, 2, "the failed read is repeated until one answers, and no longer");
  assert.deepEqual(harness.streams, [], "the read that answered does not open a stream either");
  assert.deepEqual(texts(harness), ["The old names stay."]);
  harness.controller.stop();
});

test("a page that hears nothing about the agent keeps reading as before", async () => {
  const harness = createHarness({ conversationResponse: { events: [answer] } });
  await harness.flush();
  harness.setAgent(undefined);
  await harness.wait(9);
  assert.equal(harness.requests.length, 4, "an older Studio does not say it");

  harness.setAgent(asleep("1.0"));
  await harness.wait(3);
  harness.setAgent(undefined);
  const heard = harness.requests.length;
  await harness.wait(9);
  assert.equal(harness.requests.length, heard + 3, "nor does a refused read");
  harness.controller.stop();
});
