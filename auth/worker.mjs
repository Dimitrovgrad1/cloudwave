// The relay sees the OAuth grant only while forwarding it, never a user's profile.
const redirect = "http://127.0.0.1:43821/callback"
const tokenURL = "https://secure.soundcloud.com/oauth/token"
const headers = { "cache-control": "no-store", "content-type": "application/json" }

export function fail(status, reason, stage = "relay", upstream) {
  const fields = { ...headers, "x-cloudwave-stage": stage, "x-cloudwave-error": reason }
  if (upstream) fields["x-cloudwave-upstream-status"] = String(upstream)
  return new Response("{}", { status, headers: fields })
}

// A single, bounded replay guard per relay process. No grant or verifier is
// retained. The check and reservation are synchronous after hashing.
const seen = new Map()
async function acceptCode(code) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(code))
  const key = Array.from(new Uint8Array(digest)).join(".")
  const now = Date.now()
  for (const [hash, expires] of seen) {
    if (expires > now) break
    seen.delete(hash)
  }
  if (seen.has(key)) return fail(409, "duplicate_code")
  if (seen.size >= 4096) return fail(429, "rate_limited")
  seen.set(key, now + 10 * 60 * 1000)
}

// Never forward free-form error_description, token responses, or HTML from
// the provider. Only a fixed vocabulary is eligible for diagnostics.
const oauthErrors = new Set([
  "invalid_client", "invalid_grant", "invalid_request", "access_denied",
  "invalid_scope", "unauthorized_client", "unsupported_grant_type",
  "server_error", "temporarily_unavailable"
])

async function readJson(response) {
  if (!response.body) return null
  const decoder = new TextDecoder()
  let text = ""
  let size = 0
  for await (const chunk of response.body) {
    size += chunk.length
    if (size > 65536) return null
    text += decoder.decode(chunk, { stream: true })
  }
  try {
    return JSON.parse(text + decoder.decode())
  } catch {
    return null
  }
}

function tokenString(value) {
  return typeof value === "string" && value.trim() !== "" && !/[\r\n]/.test(value)
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url)
    if (url.protocol !== "https:" || url.pathname !== "/token" || url.search)
      return fail(404, "invalid_request")
    if (request.method !== "POST" || request.headers.has("origin"))
      return fail(405, "invalid_request")
    if (!env.SC_ID || !env.SC_SECRET) return fail(503, "not_configured")
    const length = Number(request.headers.get("content-length"))
    if (!(length > 0 && length <= 8192)) return fail(413, "invalid_request")
    if (request.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "application/x-www-form-urlencoded")
      return fail(415, "invalid_request")

    const fields = new URLSearchParams(await request.text())
    const grant = fields.get("grant_type")
    const allowed = grant === "authorization_code"
      ? ["code", "code_verifier", "redirect_uri"]
      : grant === "refresh_token" ? ["refresh_token"] : null
    if (!allowed) return fail(400, "unsupported_grant_type")
    if (fields.get("client_id") !== env.SC_ID) return fail(400, "invalid_client")
    if (fields.size !== allowed.length + 2 || !allowed.every(key => fields.get(key)))
      return fail(400, "invalid_request")
    if (grant === "authorization_code") {
      if (fields.get("redirect_uri") !== redirect) return fail(400, "invalid_redirect")
      if (!/^[A-Za-z0-9._~-]{43,128}$/.test(fields.get("code_verifier")))
        return fail(400, "invalid_verifier")
      const problem = await acceptCode(fields.get("code"))
      if (problem) return problem
    }
    fields.set("client_secret", env.SC_SECRET)
    const signal = AbortSignal.timeout(10000)
    try {
      const response = await fetch(tokenURL, {
        method: "POST", redirect: "error", body: fields, signal,
        headers: { accept: "application/json", "user-agent": "CloudWave/0.6.1" }
      })
      const data = await readJson(response)
      if (!response.ok) {
        const status = [400, 401, 403, 429].includes(response.status) ? response.status : 502
        const reason = oauthErrors.has(data?.error) ? data.error
          : status === 429 ? "rate_limited" : "upstream_rejected"
        return fail(status, reason, "soundcloud", response.status)
      }
      const { access_token, refresh_token, expires_in } = data ?? {}
      if (!tokenString(access_token) || !Number.isSafeInteger(expires_in) || expires_in <= 0 ||
          (refresh_token != null && !tokenString(refresh_token))) {
        return fail(502, "invalid_token_response", "soundcloud", response.status)
      }
      return Response.json({ access_token, refresh_token, expires_in }, {
        headers: { ...headers, "x-cloudwave-stage": "soundcloud" }
      })
    } catch {
      return signal.aborted ? fail(504, "upstream_timeout") : fail(502, "upstream_unavailable")
    }
  }
}
