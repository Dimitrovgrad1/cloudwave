import { randomUUID } from "node:crypto"
import { readFileSync } from "node:fs"
import { createServer } from "node:http"
import { pathToFileURL } from "node:url"
import worker, { fail } from "./worker.mjs"

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i

export function createRelay(settings, log = console.info) {
  if (!settings.SC_ID || !settings.SC_SECRET) throw new Error("Missing SoundCloud settings")
  const clients = new Map()
  let pending = 0
  const reset = setInterval(() => clients.clear(), 60000).unref()

  async function handle(req, event) {
    if (req.url !== "/token" || req.method !== "POST") return fail(404, "invalid_request")
    if (req.headers["x-forwarded-proto"] !== "https") return fail(403, "require_https")
    if ("origin" in req.headers) return fail(403, "origin_forbidden")
    const length = Number(req.headers["content-length"])
    if (!(length > 0 && length <= 8192)) return fail(413, "invalid_request")
    const ip = req.headers["x-forwarded-for"]?.split(",").at(-1).trim() || req.socket.remoteAddress
    const hits = (clients.get(ip) || 0) + 1
    if (hits > 15 || (hits === 1 && clients.size >= 4096) || pending >= 12)
      return fail(429, "rate_limited")
    clients.set(ip, hits)
    pending++
    try {
      const chunks = []
      for await (const chunk of req) chunks.push(chunk)
      const body = Buffer.concat(chunks)
      const grant = new URLSearchParams(body.toString()).get("grant_type")
      if (grant === "authorization_code" || grant === "refresh_token") event.operation = grant
      const request = new Request("https://localhost/token", {
        method: "POST", body,
        headers: { "content-length": String(length), "content-type": req.headers["content-type"] || "" }
      })
      return await worker.fetch(request, settings)
    } finally {
      pending--
    }
  }

  const server = createServer({ requestTimeout: 12000, headersTimeout: 8000, maxHeaderSize: 8192 }, async (req, res) => {
    const supplied = req.headers["x-cloudwave-request-id"]
    const requestId = uuid.test(supplied) ? supplied : randomUUID()
    const event = { event: "oauth", request_id: requestId, operation: "validation" }
    let response
    try {
      response = await handle(req, event)
    } catch {
      response = fail(502, "relay_error")
    }
    response.headers.set("x-cloudwave-request-id", requestId)
    // Keep this allowlist independent of request and provider input.
    log(JSON.stringify({
      ...event, stage: response.headers.get("x-cloudwave-stage"),
      status: response.status, upstream_status: response.headers.get("x-cloudwave-upstream-status"),
      error: response.headers.get("x-cloudwave-error")
    }))
    if (res.destroyed) return
    const bytes = Buffer.from(await response.arrayBuffer())
    res.writeHead(response.status, {
      ...Object.fromEntries(response.headers), ...(!response.ok && { connection: "close" })
    })
    res.end(bytes)
  })
  server.once("close", () => clearInterval(reset))
  return server
}

// Importing the server in tests must never load the deployment's key file.
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const settings = process.env.KEY_FILE ? JSON.parse(readFileSync(process.env.KEY_FILE, "utf8")) : process.env
    createRelay(settings).listen(43822, process.env.LISTEN || "127.0.0.1")
  } catch {
    // A JSON parse error may include excerpts from a key file.
    console.error("Could not load CloudWave OAuth settings")
    process.exitCode = 1
  }
}
