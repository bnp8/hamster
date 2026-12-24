import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { createActivityFixture, elapse, evidence, threadId, threadSnapshot, until } from './thread-activity-fixture.mjs';

/**
 * A thread that Chief answered, open and visible while Chief's workspace sleeps: the stored
 * answer stays, the page asks no more often than for a thread without an answer (plus the one
 * read of the answer), and it follows the workspace again when that wakes.
 */
const conversation = 'stored-conversation';
const answered = 'The export keeps the old file names.';
const later = 'The new report has them too.';
const event = (id, text) => ({ type: 'message.completed', meta: { id, at: '2026-11-12T12:01:00.000Z' }, data: { turnId: id, stepIndex: 0, message: text } });
const threadPath = `/api/v1/threads/${threadId}`;
const conversationPath = `/api/v1/conversations/${conversation}`;

const fixture = await createActivityFixture();
let browser;
let agent = { id: conversation, live: false, storedThrough: '1.0' };
const asked = [];
const count = path => asked.filter(item => item === path).length;
const errors = [];

try {
  browser = await chromium.launch({
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE }
      : process.platform === 'darwin' ? { executablePath: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' } : {}),
    headless: true,
  });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(12000);
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith('/api/')) asked.push(path);
  });
  // As Studio answers: the repeated read says whether an agent can be followed, and so does the
  // conversation; the stream answers only while one can.
  await page.route('**/api/v1/intelligence/presentation?**', route => {
    const named = new URL(route.request().url()).searchParams.get('conversationId') === conversation;
    return route.fulfill({ json: { inputs: [], records: [], ...(named ? { agent } : {}) } });
  });
  await page.route(`**${conversationPath}`, route => route.fulfill({
    json: { id: conversation, agentSessionId: 'session', events: [event('first', answered)], agent },
  }));
  await page.route(`**${conversationPath}/stream?**`, route => agent.live
    ? route.fulfill({ contentType: 'application/x-ndjson', body: `${JSON.stringify(event('second', later))}\n` })
    : route.fulfill({ status: 503, json: { error: 'Chief’s workspace is asleep.' } }));
  await page.clock.install();
  const open = async conversationId => {
    fixture.set({ ...threadSnapshot({ delegated: false }), conversationId });
    asked.length = 0;
    await page.goto('about:blank');
    await page.goto(`${fixture.base}#thread=${threadId}`);
    await page.getByText('Thread detail loaded', { exact: true }).first().waitFor();
  };

  await open(null);
  await elapse(page, 120_000, threadPath);
  const without = asked.length;

  await open(conversation);
  await page.getByText(answered, { exact: true }).waitFor();
  await elapse(page, 120_000, threadPath);
  await page.getByText(answered, { exact: true }).waitFor();
  assert.equal(count(`${conversationPath}/stream`), 0, 'the stream is not tried while the workspace sleeps');
  assert.equal(count(conversationPath), 1, 'the stored answer is read once in two minutes');
  // Two runs of the same clock can differ by one tick of the thread and presentation reads.
  assert.ok(asked.length <= without + 1 + 2, `${asked.length} requests in two minutes, ${without} for a thread without an answer`);
  await evidence(page, 'thread-sleeping-workspace.png', { fullPage: false });

  await page.evaluate(() => { window.__sameVisit = true; });
  agent = { id: conversation, live: true, storedThrough: null };
  await elapse(page, 3_000, threadPath);
  await page.getByText(later, { exact: true }).waitFor();
  await until(() => count(`${conversationPath}/stream`) >= 1, 'the page follows the workspace again');
  assert.equal(await page.evaluate(() => window.__sameVisit), true, 'without a reload');
  assert.deepEqual(errors, []);
  console.log(`Sleeping workspace: ${without} requests without an answer, the answer read once, followed again after the wake.`);
} finally {
  await browser?.close();
  await fixture.close();
}
