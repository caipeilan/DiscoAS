import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import ts from "typescript";

const source = ts.transpileModule(fs.readFileSync(new URL("../src/features/updates/useUpdateCheck.ts", import.meta.url), "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext },
}).outputText;
const deferred = () => { let resolve, reject; const promise = new Promise((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; };
async function harness() {
  const slots = [], effects = [], requests = [], releases = [], notices = [];
  let cursor = 0, mounted = true, writesAfterUnmount = 0;
  const React = {
    useState(initial) { const index = cursor++; if (!(index in slots)) slots[index] = initial;
      return [slots[index], (next) => { if (!mounted) writesAfterUnmount++; slots[index] = next; }]; },
    useRef(initial) { const index = cursor++; if (!(index in slots)) slots[index] = { current: initial }; return slots[index]; },
    useEffect(effect) { const index = cursor++; if (!(index in slots)) { slots[index] = true; effects.push(effect); } },
  };
  globalThis.__updateTest = { React, bridge: { checkForUpdates() { const request = deferred(); requests.push(request); return request.promise; } }, i18n: { errorText: (error) => String(error) } };
  const imports = { react: "React", "../../services/desktop": "bridge", "../../i18n": "i18n" };
  const compiled = source.replace(/import\s+\{([^}]+)\}\s+from\s+"([^"]+)";/g, (_, names, path) => {
    assert.ok(imports[path]); return `const {${names}} = globalThis.__updateTest.${imports[path]};`;
  });
  const { useUpdateCheck } = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString("base64")}#${Math.random()}`);
  const cleanups = [];
  const render = () => {
    cursor = 0;
    const controller = useUpdateCheck(info => releases.push(info), (text, error = false) => notices.push({ text, error }));
    while (effects.length) cleanups.push(effects.shift()());
    return controller;
  };
  return { render, requests, releases, notices, unmount() { cleanups.forEach((cleanup) => cleanup()); mounted = false; },
    get writesAfterUnmount() { return writesAfterUnmount; } };
}
test.after(() => { delete globalThis.__updateTest; });
test("mount and rerender do not query releases, and repeated clicks share one request", async () => {
  const app = await harness(); app.render(); app.render(); assert.equal(app.requests.length, 0);
  const first = app.render().check(); await app.render().check(); assert.equal(app.requests.length, 1);
  assert.equal(app.render().busy, true);
  app.requests[0].resolve({ status: "up_to_date", latestVersion: "2.0.0" }); await first;
  assert.equal(app.render().busy, false);
  assert.deepEqual(app.notices, [{ text: "当前已是最新版本", error: false }]);
  assert.deepEqual(app.releases, []);
  app.unmount();
});
test("a newer release supplies its unchanged Markdown and installer links to the dialog once", async () => {
  const app = await harness();
  const pending = app.render().check();
  const release = { status: "update_available", latestVersion: "2.2.1", releaseNotes: "## 更新说明\n\n- 修复歌单排序",
    downloadUrl: "https://github.com/caipeilan/DiscoAS/releases/download/v2.2.1/DiscoAS_2.2.1_x64-setup.exe" };
  app.requests[0].resolve(release); await pending;
  app.render();
  assert.deepEqual(app.releases, [release]);
  assert.deepEqual(app.notices, []);
  app.unmount();
});
test("network failure uses an error notice and permits a retry with a distinct no-release notice", async () => {
  const app = await harness(); const failed = app.render().check();
  app.requests[0].reject("错误：网络连接超时"); await failed;
  assert.equal(app.render().busy, false);
  const retry = app.render().check();
  app.requests[1].resolve({ status: "no_release" }); await retry;
  assert.deepEqual(app.notices, [
    { text: "错误：网络连接超时", error: true },
    { text: "暂时没有正式发布版本", error: false },
  ]);
  assert.deepEqual(app.releases, []);
  app.unmount();
});
test("leaving the about page discards a late release without updating the view or opening a dialog", async () => {
  const app = await harness(); const pending = app.render().check(); app.unmount();
  app.requests[0].resolve({ status: "update_available", latestVersion: "2.1.0" }); await pending;
  assert.equal(app.writesAfterUnmount, 0);
  assert.deepEqual(app.releases, []);
  assert.deepEqual(app.notices, []);
});
test("leaving the about page also discards a late failure notice", async () => {
  const app = await harness(); const pending = app.render().check(); app.unmount();
  app.requests[0].reject("错误：网络连接超时"); await pending;
  assert.equal(app.writesAfterUnmount, 0);
  assert.deepEqual(app.notices, []);
});
