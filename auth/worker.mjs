// Deploy behind HTTPS with request rate limiting. No cookies, logs or token storage.
const redirect = "http://127.0.0.1:43821/callback"
const tokenURL = "https://secure.soundcloud.com/oauth/token"
const headers = { "cache-control": "no-store", "content-type": "application/json" }
const fail = (status,stage="relay") => new Response("{}", {status,headers:{...headers,"x-cloudwave-stage":stage}})

// One exchange per code in this worker, including concurrent submissions. Store only
// bounded, short-lived fingerprints. SoundCloud also enforces one-time redemption.
const seen = new Map()
async function acceptCode(code) {
  const digest = await crypto.subtle.digest("SHA-256",new TextEncoder().encode(code))
  const key = Array.from(new Uint8Array(digest)).join(".")
  const now=Date.now()
  for (const [hash,expires] of seen) {
    if (expires > now) break
    seen.delete(hash)
  }
  if (seen.has(key)) return 409
  if (seen.size >= 4096) return 429
  seen.set(key,now + 5 * 60 * 1000)
  return 0
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url)
    if (url.protocol !== "https:" || url.pathname !== "/token" || url.search) return fail(404)
    if (request.method !== "POST" || request.headers.has("origin")) return fail(405)
    if (!env.SC_ID || !env.SC_SECRET) return fail(503)
    const length = Number(request.headers.get("content-length"))
    if (!(length > 0 && length <= 8192)) return fail(413)
    if (request.headers.get("content-type")?.split(";")[0] !== "application/x-www-form-urlencoded") return fail(415)
    const fields = new URLSearchParams(await request.text())
    const grant = fields.get("grant_type")
    const allowed = grant === "authorization_code"
      ? ["code", "code_verifier", "redirect_uri"]
      : grant === "refresh_token" ? ["refresh_token"] : null
    if (!allowed || fields.get("client_id") !== env.SC_ID) return fail(400)
    if (fields.size !== allowed.length + 2 || !allowed.every(key => fields.get(key))) return fail(400)
    if (grant === "authorization_code" && (fields.get("redirect_uri") !== redirect ||
        !/^[A-Za-z0-9._~-]{43,128}$/.test(fields.get("code_verifier")))) return fail(400)
    if (grant === "authorization_code") {
      const problem=await acceptCode(fields.get("code"))
      if (problem) return fail(problem)
    }
    fields.set("client_secret", env.SC_SECRET)
    try {
      const response = await fetch(tokenURL, {
        method: "POST", redirect: "error", body: fields, headers: { accept: "application/json", "user-agent": "CloudWave/0.6.0" },
        signal: AbortSignal.timeout(10000)
      })
      if (!response.ok) return fail([400,401,403,429].includes(response.status) ? response.status : 502,"soundcloud")
      const { access_token, refresh_token, expires_in } = await response.json()
      if (!access_token || !Number.isInteger(expires_in)) return fail(502)
      return Response.json({ access_token, refresh_token, expires_in }, { headers })
    } catch { return fail(502) }
  }
}
