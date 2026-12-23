import { apiError, readJsonBody, withSecurityHeaders } from "../http"
import type { AuthService } from "./service"

const redirectPattern = /^http:\/\/127\.0\.0\.1:(\d{4,5})\/callback$/
const appPattern = /^[A-Za-z][A-Za-z ]{0,31}$/
const hostPattern = /^[^\x00-\x1f\x7f]{1,64}$/
const statePattern = /^[A-Za-z0-9_-]{16,128}$/
const challengePattern = /^[A-Za-z0-9_-]{43}$/

type NativeRequest = {
  readonly app: string
  readonly host: string
  readonly redirect_uri: string
  readonly state: string
  readonly code_challenge: string
}

function parseRequest(fields: URLSearchParams): NativeRequest | undefined {
  const request = {
    app: fields.get("app") ?? "",
    host: fields.get("host") ?? "",
    redirect_uri: fields.get("redirect_uri") ?? "",
    state: fields.get("state") ?? "",
    code_challenge: fields.get("code_challenge") ?? "",
  }
  const port = Number(redirectPattern.exec(request.redirect_uri)?.[1] ?? 0)
  if (port < 1024 || port > 65535) return undefined
  if (!appPattern.test(request.app) || !hostPattern.test(request.host)) return undefined
  if (!statePattern.test(request.state) || !challengePattern.test(request.code_challenge)) return undefined
  return request
}

const escape = (text: string) =>
  text.replace(/[&<>"']/g, (character) => `&#${character.charCodeAt(0)};`)

function page(body: string, status = 200): Response {
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>YCoding sign-in</title><style>
:root{color-scheme:light dark}body{margin:0;font:15px/1.5 system-ui,sans-serif;background:Canvas;color:CanvasText}
main{max-width:28rem;margin:4rem auto;padding:0 1.25rem}h1{font-size:1.5rem;margin:0 0 1rem}
dl{display:grid;grid-template-columns:max-content 1fr;gap:.5rem 1rem;margin:1.5rem 0}dt{opacity:.7}dd{margin:0;overflow-wrap:anywhere}
button,a.action{font:inherit;display:inline-block;min-height:2.75rem;padding:.6rem 1.1rem;margin:0 .5rem .5rem 0;border-radius:.5rem;border:1px solid GrayText;background:ButtonFace;color:ButtonText;text-decoration:none;cursor:pointer;box-sizing:border-box}
button[value=allow],a.action{background:Highlight;color:HighlightText;border-color:Highlight}
</style></head><body><main>${body}</main></body></html>`
  return withSecurityHeaders(new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "referrer-policy": "same-origin",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' http://127.0.0.1:*; frame-ancestors 'none'; base-uri 'none'",
    },
  }))
}

export async function nativeAuthorize(
  service: AuthService,
  request: Request,
  url: URL,
  userID: string | undefined,
): Promise<Response> {
  const submitted = request.method === "POST" ? new URLSearchParams(await request.text()) : undefined
  const parsed = parseRequest(submitted ?? url.searchParams)
  if (!parsed) return page("<h1>This sign-in link is not valid</h1><p>Start sign-in again from the app.</p>", 400)
  if (userID === undefined) {
    const back = encodeURIComponent(`${url.pathname}?${new URLSearchParams(parsed).toString()}`)
    return page(`<h1>Sign in to continue</h1><p>${escape(parsed.app)} on ${escape(parsed.host)} is asking to use your YCoding account.</p><p><a class="action" href="/api/auth/google/start?redirect_after=${back}">Sign in with Google</a></p><p>With an access key, sign in at <a href="/remote/">/remote</a>, then start sign-in again from the app.</p>`)
  }
  if (!submitted) {
    const fields = Object.entries(parsed)
      .map(([name, value]) => `<input type="hidden" name="${name}" value="${escape(value)}">`)
      .join("")
    return page(`<h1>Allow ${escape(parsed.app)} to use your account?</h1><dl><dt>App</dt><dd>${escape(parsed.app)}</dd><dt>Computer</dt><dd>${escape(parsed.host)}</dd><dt>Account</dt><dd>${escape(userID)}</dd></dl><p>It gets the same access as signing in on the Web: it can use your machines, send prompts, answer approvals and manage your devices until you sign it out. Allow this only if you just started sign-in on that computer.</p><form method="post" action="/api/auth/native/authorize">${fields}<button name="decision" value="allow">Allow</button><button name="decision" value="cancel">Cancel</button></form>`)
  }
  const target = new URL(parsed.redirect_uri)
  target.searchParams.set("state", parsed.state)
  if (submitted.get("decision") === "allow")
    target.searchParams.set("code", await service.issueNativeCode({ userID, codeChallenge: parsed.code_challenge, redirectURI: parsed.redirect_uri }))
  else target.searchParams.set("error", "cancelled")
  return withSecurityHeaders(new Response(null, { status: 303, headers: { location: target.toString(), "cache-control": "no-store", "referrer-policy": "no-referrer" } }))
}

export async function nativeToken(
  service: AuthService,
  request: Request,
  cookie: (token: string) => string,
): Promise<Response> {
  const body = await readJsonBody(request)
  const fields = typeof body === "object" && body !== null ? body : {}
  const code = Reflect.get(fields, "code")
  const verifier = Reflect.get(fields, "verifier")
  const redirectURI = Reflect.get(fields, "redirectUri")
  if (typeof code !== "string" || typeof verifier !== "string" || typeof redirectURI !== "string" || !challengePattern.test(verifier))
    return apiError(400, "invalid_message", "Sign-in code is not available")
  const redeemed = await service.redeemNativeCode({ code, verifier, redirectURI })
  if (!redeemed.ok)
    return redeemed.reason === "expired"
      ? apiError(410, "invalid_message", "Sign-in code expired")
      : apiError(400, "invalid_message", "Sign-in code is not available")
  return withSecurityHeaders(new Response(null, { status: 204, headers: { "cache-control": "no-store", "set-cookie": cookie(redeemed.token) } }))
}
