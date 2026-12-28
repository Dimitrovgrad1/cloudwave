import assert from "node:assert/strict"
import worker from "./worker.mjs"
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
