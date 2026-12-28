// What keeps a browser from getting push notifications, and the server's key as a browser wants it.
import assert from "node:assert/strict";
import { test } from "node:test";
import { keyBytes, pushBlock, pushTurn } from "../../app/_lib/push.ts";

const works = { serviceWorker: true, pushManager: true, secure: true, ios: false, standalone: false, permission: "default" } as const;

test("a browser that can is offered push notifications", () => {
  assert.equal(pushBlock(works), null);
  assert.equal(pushBlock({ ...works, permission: "granted" }), null);
  assert.equal(pushBlock({ ...works, ios: true, standalone: true }), null);
});

test("what keeps a browser from them is said, the first thing to fix first", () => {
  assert.equal(pushBlock({ ...works, serviceWorker: false }), "unsupported");
  assert.equal(pushBlock({ ...works, pushManager: false }), "unsupported");
  assert.equal(pushBlock({ ...works, secure: false }), "insecure");
  assert.equal(pushBlock({ ...works, permission: "denied" }), "blocked");
  // a tab on an iPhone has no PushManager; the installed app has
  assert.equal(pushBlock({ ...works, ios: true, pushManager: false }), "install");
  assert.equal(pushBlock({ ...works, ios: true, standalone: true, pushManager: false }), "unsupported");
  assert.equal(pushBlock({ ...works, pushManager: false, secure: false, permission: "denied" }), "unsupported");
  assert.equal(pushBlock({ ...works, secure: false, permission: "denied" }), "insecure");
});

test("push work runs alone, gives up waiting for another tab, and runs without locks too", async (t) => {
  const locks = (value: unknown) => Object.defineProperty(navigator, "locks", { value, configurable: true });
  t.after(() => locks(undefined));
  locks(undefined);
  assert.equal(await pushTurn(async () => 7), 7);
  t.mock.method(AbortSignal, "timeout", () => AbortSignal.abort(new DOMException("too long", "TimeoutError")));
  locks({ request: async (_: string, { signal }: LockOptions) => signal!.throwIfAborted() });
  await assert.rejects(pushTurn(async () => 7), { message: "Another tab is still busy with this device's notifications" });
});

test("the key's bytes come out of base64url", () => {
  // 0xfb 0xff: both letters base64url has instead of + and /, and every length of missing padding
  for (const bytes of [[0xfb, 0xff, 0xfe], [4, 251, 255], [4], [4, 255], Array.from({ length: 65 }, (_, i) => i * 3)]) {
    assert.deepEqual([...keyBytes(Buffer.from(bytes).toString("base64url"))], bytes);
  }
});
