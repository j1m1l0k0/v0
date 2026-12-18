// Serves the Worker on http://127.0.0.1:<port> with the D1 stand-in, for the Rust cross-tests:
//   node cloud/test/serve.js 8787   then   VICELINK_WORKER_URL=http://127.0.0.1:8787 cargo test -- --ignored worker_
// Fluxer is faked: /v1/auth/callback?state=<id>&code=ok signs in as "Tide".
import http from "node:http";
import { handle } from "../src/index.js";
import { makeDb } from "./d1shim.js";

const port = +(process.argv[2] || 8787);
const env = {
  DB: makeDb(), TOKEN_KEY: "k".repeat(40), FLUXER_CLIENT_ID: "cid", FLUXER_CLIENT_SECRET: "x",
  PUBLIC_BASE_URL: `http://127.0.0.1:${port}`, FLUXER_AUTHORIZE_URL: "https://fluxer.invalid/authorize",
  FLUXER_TOKEN_URL: "https://fluxer.invalid/token", FLUXER_USERINFO_URL: "https://fluxer.invalid/userinfo",
};
const fakeFetch = async (url) =>
  url.endsWith("/token") ? Response.json({ access_token: "a" }) : Response.json({ sub: "42", username: "Tide" });

http.createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const body = chunks.length ? Buffer.concat(chunks) : undefined;
  const r = await handle(
    new Request(`http://127.0.0.1:${port}${req.url}`, { method: req.method, headers: { ...req.headers, "cf-connecting-ip": "127.0.0.1" }, body: req.method === "GET" || req.method === "HEAD" ? undefined : body }),
    env, { fetchImpl: fakeFetch },
  );
  res.writeHead(r.status, Object.fromEntries(r.headers));
  res.end(Buffer.from(await r.arrayBuffer()));
}).listen(port, "127.0.0.1", () => console.log(`worker on ${port}`));
