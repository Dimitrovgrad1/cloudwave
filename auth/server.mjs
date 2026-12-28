import {createServer} from "node:http"
import worker from "./worker.mjs"

import {readFileSync} from "node:fs"
const settings = process.env.KEY_FILE ? JSON.parse(readFileSync(process.env.KEY_FILE,"utf8")) : process.env
if (!settings.SC_ID || !settings.SC_SECRET) throw new Error("Missing SoundCloud settings")
const clients=new Map()
setInterval(()=>clients.clear(),60000).unref()
const server = createServer({requestTimeout:12000,headersTimeout:8000,maxHeaderSize:8192}, async (req,res) => {
  const fail = code => {
    console.warn("OAuth relay HTTP",code)
    res.writeHead(code, {"cache-control":"no-store","x-cloudwave-stage":"relay",connection:"close"})
    res.end()
  }
  if (req.url !== "/token" || req.method !== "POST") return fail(404)
  if (req.headers["x-forwarded-proto"] !== "https" || req.headers.origin) return fail(403)
  const length = Number(req.headers["content-length"])
  if (!(length > 0 && length <= 8192)) return fail(413)
  const ip=req.headers["x-forwarded-for"]?.split(",").at(-1).trim() || req.socket.remoteAddress
  const hits=(clients.get(ip)||0)+1
  if (hits>15 || clients.size>4096) return fail(429)
  clients.set(ip,hits)
  if (pending >= 12) return fail(429)
  pending++
  try {
    const chunks=[]
    for await (const chunk of req) chunks.push(chunk)
    const request = new Request("https://localhost/token", {
      method:"POST", body:Buffer.concat(chunks),
      headers:{"content-length": String(length),"content-type":req.headers["content-type"] || ""}
    })
    const response = await worker.fetch(request, settings)
    if (!response.ok) console.warn("OAuth",response.headers.get("x-cloudwave-stage"),"HTTP",response.status)
    res.writeHead(response.status, Object.fromEntries(response.headers))
    res.end(Buffer.from(await response.arrayBuffer()))
  } catch {
    if (!res.headersSent) fail(502)
    else res.destroy()
  } finally { pending-- }
})
let pending = 0
server.listen(43822,process.env.LISTEN || "127.0.0.1")
