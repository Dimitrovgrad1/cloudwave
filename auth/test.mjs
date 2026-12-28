import assert from "node:assert/strict"
import worker from "./worker.mjs"
import { createRelay } from "./server.mjs"
import { once } from "node:events"
import { randomUUID } from "node:crypto"

const localFetch = globalThis.fetch
const env = { SC_ID: "test-id", SC_SECRET: "server-only" }
let calls = 0
globalThis.fetch = async (target, options) => {
  calls++
  assert.equal(target, "https://secure.soundcloud.com/oauth/token")
  assert.equal(options.body.get("client_secret"), env.SC_SECRET)
  assert.equal(options.body.get("client_id"),env.SC_ID)
  assert.equal(options.headers.accept,"application/json")
  if (options.body.get("grant_type") === "authorization_code") {
    assert.equal(options.body.get("redirect_uri"), auth.redirect_uri)
    assert.equal(options.body.get("code_verifier"), auth.code_verifier)
  }
  assert.equal(options.redirect, "error")
  return Response.json({access_token:"test-access",refresh_token:"test-refresh",expires_in:3600,private_field:"hidden"})
}
function send(data) {
  const body = new URLSearchParams({ client_id: env.SC_ID, ...data })
  return worker.fetch(new Request("https://example.org/token", {method:"POST",body,headers:{"content-length":String(body.toString().length)}}),env)
}
const auth={grant_type:"authorization_code",code:"demo",code_verifier:"a".repeat(43),redirect_uri:"http://127.0.0.1:43821/callback"}
for (const bad of [{...auth,client_id:"other"},{grant_type:"client_credentials"},{...auth,redirect_uri:"https://bad.invalid"},{...auth,client_secret:"anything"},{...auth,code_verifier:"short"}]) {
  assert.equal((await send(bad)).status,400)
}
assert.equal(calls,0)
for (const data of [auth,{grant_type:"refresh_token",refresh_token:"demo"}]) {
  const res=await send(data)
  assert.equal(res.headers.get("cache-control"),"no-store")
  assert.deepEqual(await res.json(),{access_token:"test-access",refresh_token:"test-refresh",expires_in:3600})
}
assert.equal(calls,2)

assert.equal((await send(auth)).status,409)
assert.equal(calls,2)
const pair = await Promise.all([send({...auth,code:"concurrent"}),send({...auth,code:"concurrent"})])
assert.deepEqual(pair.map(r=>r.status).sort(),[200,409])
assert.equal(calls,3)
globalThis.fetch = async () => new Response("sensitive body", {status:403})
const denied=await send({...auth,code:"denied"})
assert.equal(denied.status,403)
assert.equal(denied.headers.get("x-cloudwave-stage"),"soundcloud")
assert.equal(await denied.text(),"{}")
const invalid=await send({...auth,client_id:"invalid"})
assert.equal(invalid.headers.get("x-cloudwave-stage"),"relay")

// Exercise the actual HTTP adapter on a loopback-only random port.
// All upstream fetch calls are mocks, including refresh and network failure.
const events = []
const relay = createRelay(env, message => events.push(JSON.parse(message)))
relay.listen(0, "127.0.0.1")
await once(relay, "listening")
const base = "http://127.0.0.1:" + relay.address().port
function local(data, headers = {}) {
  return localFetch(base + "/token", {
    method: "POST",
    body: new URLSearchParams({ client_id: env.SC_ID, ...data }),
    headers: { "x-forwarded-proto": "https", ...headers },
    redirect: "error"
  })
}

try {
  assert.throws(() => createRelay({ SC_ID: env.SC_ID }), /Missing SoundCloud settings/)
  const forbidden = await local(auth, { origin: "https://example.invalid" })
  assert.equal(forbidden.status, 403)
  assert.equal(forbidden.headers.get("x-cloudwave-error"), "origin_forbidden")
  assert.equal(forbidden.headers.get("x-cloudwave-stage"), "relay")
  const insecure = await local(auth, { "x-forwarded-proto": "http" })
  assert.equal(insecure.status, 403)
  assert.equal(insecure.headers.get("x-cloudwave-error"), "require_https")

  let exchanges = 0
  globalThis.fetch = async (_url, { body }) => {
    exchanges++
    const code = body.get("code")
    const refresh = body.get("refresh_token")
    const user = (code || refresh).at(-1)
    if (code) {
      assert.equal(body.get("code_verifier"), user.repeat(43))
      await new Promise(resolve => setTimeout(resolve, user === "a" ? 30 : 1))
    }
    return Response.json({
      access_token: "sensitive-access-" + user, expires_in: 3600,
      refresh_token: (code ? "sensitive-initial-" : "sensitive-rotated-") + user,
      private_info: "sensitive-details"
    })
  }
  const ids = [randomUUID(), randomUUID()]
  const login = (user, id) => local(
    { ...auth, code: "sensitive-code-" + user, code_verifier: user.repeat(43) },
    { "X-CloudWave-Request-ID": id }
  )
  const users = await Promise.all([login("a", ids[0]), login("b", ids[1])])
  for (const [i, response] of users.entries()) {
    const user = i === 0 ? "a" : "b"
    assert.equal(response.status, 200)
    assert.equal(response.headers.get("x-cloudwave-request-id"), ids[i])
    assert.equal(response.headers.get("cache-control"), "no-store")
    const grant = await response.json()
    assert.deepEqual(grant, {
      access_token: "sensitive-access-" + user, expires_in: 3600, refresh_token: "sensitive-initial-" + user
    })
    const refreshed = await local({ grant_type: "refresh_token", refresh_token: grant.refresh_token })
    assert.equal((await refreshed.json()).refresh_token, "sensitive-rotated-" + user)
  }
  assert.equal(exchanges, 4)
  const replay = await login("a", randomUUID())
  assert.equal(replay.status, 409)
  assert.equal(replay.headers.get("x-cloudwave-error"), "duplicate_code")
  assert.equal(exchanges, 4)
  const forgedId = await local({ ...auth, client_id: "bad" }, { "x-cloudwave-request-id": "sensitive-header" })
  assert.match(forgedId.headers.get("x-cloudwave-request-id"), /^[0-9a-f-]{36}$/)
  assert.equal(forgedId.headers.get("x-cloudwave-error"), "invalid_client")

  for (const [http, input, code, error] of [
    [400, "invalid_grant", 400, "invalid_grant"],
    [401, "invalid_client", 401, "invalid_client"],
    [403, "sensitive-message", 403, "upstream_rejected"],
    [429, "sensitive-limit", 429, "rate_limited"],
    [503, "temporarily_unavailable", 502, "temporarily_unavailable"],
    [200, "bad", 502, "invalid_token_response"]
  ]) {
    globalThis.fetch = async () => Response.json({
      error: input, error_description: "sensitive-provider-text", access_token: "sensitive-token", expires_in: 0
    }, { status: http })
    const response = await local({ ...auth, code: "sensitive-code-" + http })
    assert.equal(response.status, code)
    assert.equal(response.headers.get("x-cloudwave-stage"), "soundcloud")
    assert.equal(response.headers.get("x-cloudwave-error"), error)
    assert.equal(response.headers.get("x-cloudwave-upstream-status"), String(http))
    assert.equal(await response.text(), "{}")
  }
  globalThis.fetch = async () => { throw new Error("sensitive-network-error") }
  const unavailable = await local({ ...auth, code: "sensitive-code-network" })
  assert.equal(unavailable.status, 502)
  assert.equal(unavailable.headers.get("x-cloudwave-error"), "upstream_unavailable")
  const repeated = await local({ ...auth, code: "sensitive-code-network" })
  assert.equal(repeated.status, 409)
  for (const id of ids) {
    assert.equal(events.filter(e => e.request_id === id && e.status === 200).length, 1)
  }
  assert.doesNotMatch(JSON.stringify(events), /sensitive|test-id|server-only|127\.0\.0\.1|aaaaa{30}/)
  assert.ok(events.some(e => e.stage === "relay" && e.status === 403))
  assert.ok(events.some(e => e.stage === "soundcloud" && e.status === 403))
  assert.equal(events.filter(e => e.operation === "refresh_token" && e.status === 200).length, 2)
  assert.equal(events.length, 16)
  await local({ grant_type: "unknown" })
  const limited = await local({ grant_type: "unknown" })
  assert.equal(limited.status, 429)
  assert.equal(limited.headers.get("x-cloudwave-stage"), "relay")
  assert.equal(limited.headers.get("x-cloudwave-error"), "rate_limited")
} finally {
  globalThis.fetch = localFetch
  relay.close()
}
