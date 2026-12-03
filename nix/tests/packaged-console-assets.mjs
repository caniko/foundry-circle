import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { readFile, stat } from "node:fs/promises";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import { promisify } from "node:util";

const pkg = process.argv[2];
const publicDir = `${pkg}/share/foundry-circle/public`;
const urls = new Set();
const exec = promisify(execFile);
function add(url) {
  assert.match(url, /^\/api\/assets\/[\w/-]+\.(css|js|wasm)$/);
  urls.add(url);
}
function collectHtml(text) {
  for (const [, ref] of text.matchAll(/\b(?:href|src)=["']([^"']+)["']/g)) {
    if (/\.(css|js|wasm)(?:[?#]|$)/.test(ref)) add(ref);
  }
}

collectHtml(await readFile(`${publicDir}/index.html`, "utf8"));
assert([...urls].some((url) => url.endsWith(".js")), "index has no JS entrypoint");

// Signed-out SSR only needs OIDC discovery at startup; no tokens, login, DB
// or Foundry credentials are involved.
const discovery = createServer((request, response) => {
  const issuer = `http://${request.headers.host}`;
  if (request.url === "/.well-known/openid-configuration") {
    response.setHeader("content-type", "application/json");
    response.end(JSON.stringify({
      issuer,
      authorization_endpoint: `${issuer}/authorize`,
      token_endpoint: `${issuer}/token`,
      jwks_uri: `${issuer}/jwks`,
    }));
  } else {
    response.writeHead(404).end();
  }
});
discovery.listen(0, "127.0.0.1");
await once(discovery, "listening");
const issuer = `http://127.0.0.1:${discovery.address().port}`;
const broker = spawn(`${pkg}/bin/foundry-circle`, [], {
  env: {
    PATH: process.env.PATH,
    HOME: process.env.HOME,
    SSL_CERT_FILE: process.env.SSL_CERT_FILE,
    RUST_LOG: "info",
    NO_COLOR: "1",
    DIOXUS_PUBLIC_PATH: publicDir,
    FOUNDRY_CIRCLE_BIND: "127.0.0.1:0",
    FOUNDRY_CIRCLE_OIDC_ISSUER: issuer,
    FOUNDRY_CIRCLE_OIDC_CLIENT_ID: "packaged-console-check",
    FOUNDRY_CIRCLE_OIDC_PUBLIC_BASE_URL: issuer,
    FOUNDRY_WORLD_BASE_URL: issuer,
    FOUNDRY_WORLD_API_USER: "unused",
    FOUNDRY_EXPECTED_FOUNDRY_VERSION: "unused",
    FOUNDRY_CHROMIUM: "/dev/null",
  },
  stdio: ["ignore", "pipe", "inherit"],
});
const exited = once(broker, "exit");
const lines = createInterface({ input: broker.stdout });
const startup = setTimeout(() => broker.kill(), 20_000);
try {
  let origin;
  for await (const line of lines) {
    const bind = line.match(/foundry-circle listening.*\b127\.0\.0\.1:\d+/);
    if (bind) {
      origin = `http://${bind[0].match(/127\.0\.0\.1:\d+/)[0]}`;
      break;
    }
  }
  clearTimeout(startup);
  assert(origin, "packaged broker did not start");
  async function get(url, status, type, body = false) {
    const { stdout } = await exec("curl", [
      "--disable", "--noproxy", "*", "--silent", "--show-error", "--max-time", "10",
      "--dump-header", "-", "--output", body ? "-" : "/dev/null", origin + url,
    ]);
    const end = stdout.indexOf("\r\n\r\n");
    const headers = stdout.slice(0, end);
    const actual = Number(headers.match(/^HTTP\/\S+ (\d+)/)?.[1]);
    const contentType = headers.match(/^content-type:\s*([^\r\n]+)/im)?.[1];
    assert.equal(actual, status, url);
    if (type) assert.match(contentType ?? "", type, url);
    else assert(!contentType?.startsWith("text/html"), url);
    console.log(`${actual} ${contentType ?? "-"} ${url}`);
    return stdout.slice(end + 4);
  }
  for (const [page, marker] of [
    ["/api/console", "Sign in to play"],
    ["/api/console/characters", "Sign in to build a character"],
    ["/api/console/characters/draft", "Draft not found"],
  ]) {
    const html = await get(page, 200, /^text\/html/, true);
    assert(html.includes(marker), page);
    assert(html.includes("tartan-button"), page);
    collectHtml(html);
  }

  const types = {
    css: /^text\/css\b/,
    js: /^(text|application)\/javascript\b/,
    wasm: /^application\/wasm\b/,
  };
  // The wasm-bindgen snippet names in the JS module map are not URLs. The
  // emitted `module_or_path` URL supplies WASM instead of its unused default.
  for (const url of urls) {
    assert((await stat(`${publicDir}${url.slice(4)}`)).isFile(), url);
    const ext = url.split(".").at(-1);
    const body = await get(url, 200, types[ext], ext === "js");
    if (ext === "js") {
      for (const [, ref] of body.matchAll(/["'`](\/[\w./-]+\.(?:css|js|wasm))["'`]/g)) add(ref);
      for (const [, ref] of body.matchAll(/(?:from\s*|import\s*\(\s*)["'](\.{1,2}\/[\w./-]+\.js)["']/g)) {
        add(new URL(ref, `http://localhost${url}`).pathname);
      }
    }
  }
  assert([...urls].some((url) => url.endsWith(".wasm")), "bundle has no WASM URL");
  assert([...urls].some((url) => /^\/api\/assets\/tartan-ui-.*\.css$/.test(url)), "SSR has no Tartan stylesheet");
  await get("/api/assets/nonexistent.css", 404);
} finally {
  clearTimeout(startup);
  broker.kill();
  discovery.close();
  await exited;
}
