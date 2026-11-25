# 104 — Sheet private host: owner session, share grants, route boundary

**For** SHEET-01. **Status:** Accepted as ADR-032 — the owner's `/implement` run over
`SPEC-2026-11-22-sheet-private-product.md` adopted this approach as the plan of record.

The host in `server/casual-calc-host` is the reference integrator — deliberately not
multi-tenant and not authenticated. Sheet is the first product that embeds this host for one
owner, so the demo's assumptions have to be replaced at exactly four seams: *who may open the
home*, *what a document URL means*, *what the collaboration server may fetch*, and *what a
guest arriving with nothing may learn*. Everything else — the token shape, the fetch/callback
contract, ADR-012's stateless server, ADR-011's server-side OT — stays as it is.

## Identity model

Three principals, and only the first holds a credential:

- **Owner** — one, not an account system. Two doors, never both required: a secret read from `OPENCALC_OWNER_SECRET_FILE`
  (through `casual-calc-secrets`, so `FOO` + `FOO_FILE` both set is refused, and an empty file
  is refused rather than treated as unset), `POST /owner/login` compares it and sets a session
  cookie: `HttpOnly`, `SameSite=Lax`, `Secure` when the request arrived over HTTPS. Wrong
  secret gets a generic refusal that does not say what was wrong; login attempts are
  rate-limited per client address. The secret never reaches a query string, a log line or a
  tracked file. A deployment may also trust exact socket peers through
  `OPENCALC_TRUSTED_CIDRS` (ADR-033); trust is based on the TCP peer, never a forwarded
  header. Ranges fail closed: a malformed entry stops the server at boot. The secret+cookie
  gate stays as a fallback when no trusted peer matches. The laptop sandbox binds its owner
  proxy only to the laptop Tailscale IP and trusts only the pinned peer `172.18.0.4/32` — not
  the whole bridge subnet. ProDesk has two distinct listeners: `sheet.quoc.app` goes through
  Cloudflare Access and the pinned owner proxy `192.168.32.4/32`; `sheets.quoc.app` goes
  through `proxy-guest` at `.5`, deliberately **not** trusted. Cloudflare Access is the
  external identity gate; only after it admits the request does the owner proxy socket peer
  carry owner authority. The guest proxy cannot acquire that authority by forging a header.
- **Guest** — no account, no login. Holds one thing: a **share grant**, a random ≥128-bit
  token scoped to exactly one document and one role (`edit` default, `view`). The grant is a
  bearer capability: whoever holds the link has the role until the owner rotates or revokes.
  Revision 1 (tailnet-only) omitted the warning copy by owner decision. SHEET-10 restored
  the bearer-link disclosure in the share dialog (VI/EN) before any external guest route went
  live. On ProDesk, the owner copies links from `sheet.quoc.app`; `OPENCALC_SHARE_BASE_URL`
  makes them point to `https://sheets.quoc.app/share#t=...`. This guest hostname bypasses
  Cloudflare Access by design, but is served by a separate deny-by-default nginx listener;
  the host still requires a valid scoped grant for document/session/download routes. The
  warning stays adjacent to Copy because this URL is a forwardable bearer credential.
- **Agent** — MCP stdio file mode against `--root data`, as today. It receives no owner
  secret, no grant, no network route; its only coupling to the host is writing
  host-compatible files into the same store, so agent-created workbooks appear in the owner's
  recent list. Live agent presence (AGENT-03) stays out of scope.
- **Outsider** — everything else. Denied, and denied *uniformly*: a request that fails
  authorization must not reveal whether the document it named exists.

The owner session is a random session id in the cookie, checked against an in-memory table
rebuilt empty on restart — losing sessions on restart is correct for a single-owner tool, and
a persistent session store would be a second database to secure. Owner and share-signing
secrets are **separate keys with separate purposes**: rotating the owner secret invalidates
owner sessions and nothing else; `OPENCALC_SHARED_SECRET` keeps signing collab JWTs. The
legacy `OPENCALC_ADMIN_TOKEN`, when configured, is only an optional second factor; the
owner session remains the primary admin gate.

## Route matrix

Two layers, and both must hold — owner/guest authorization is enforced by the host on every
role-gated route; internal content/callback endpoints stay off the public proxy and inside the
compose network. A proxy deny is not a substitute for the host guard on owner routes.

**Layer 1 — internal-only routes, denied at the public proxy, callable only on the compose
network.** The id is a variable, so the deny is a regex, not a literal:

- `location ~ ^/api/documents/[^/]+/(content|callback)$ { return 404; }`
- `location ^~ /admin { return 404; }`
- `location ^~ /api/admin { return 404; }` (the APIs have a different prefix)

The collab container still calls `/content` and `/callback` over the internal compose
network — that traffic never crosses the proxy. The host service is `expose`d, not
published; the compose network is the trusted caller boundary because the current
collab HTTP transport does not carry a separate host-internal credential. Do not add a
published host port or attach untrusted containers to that network. The proxy rule
prevents a public request from reaching these internal endpoints.

**Layer 2 — role-gated routes, checked at the host on every request, deny-by-default.**

| Route | Owner session | Valid grant for this doc | Outsider |
| --- | --- | --- | --- |
| `/` (home) | allowed | denied | owner gate |
| `GET /api/documents` (recent list) | allowed | denied | denied |
| `POST /api/documents` (create) | allowed | denied | denied |
| `POST /api/upload` | allowed | denied | denied |
| `GET /d/{id}` (document shell) | allowed | after exchange | denied |
| `GET /api/documents/{id}/session` | allowed | after exchange | denied |
| `GET /api/documents/{id}/download` | allowed | `edit` grant (OQ7 default) | denied |
| `GET /api/documents/{id}/versions*` + restore | allowed | denied | denied |
| `/healthz`, static assets, fonts, share bootstrap | public, no metadata | public | public |

Deny-by-default is enforced by **one shared router guard**, not repeated per handler: an
`Access` guard in the spirit of `Access::permits` from
[72](72-SESSION-ACCESS-CONTROL.md) — a privileged route added tomorrow without being placed
behind the owner guard is refused. Guest document routes use the same evidence verifier and
explicit document/role match; handlers stay readable.

`GET /api/documents/{id}/session` mints the collab JWT **only** for a caller that already
proved owner session or exchanged a valid grant. The plain document id in a URL is no longer
an access grant anywhere: `/d/{id}` without either returns the generic refusal, and old
id-only links stop working on purpose — keeping them "for compatibility" would re-open
exactly the hole this closes.

## Grant lifecycle

- **Mint.** Owner action on a document creates one grant: token from the platform CSPRNG
  (≥128 bits of entropy), bound to document id + role, stored in a private sidecar
  `<id>.private` inside `data/` next to the workbook. The sidecar is gitignored; the
  integrity scan and admin listing ignore it deliberately — a `.private` file is a grant
  state, not a document, and `scan_integrity` must not report it as either metadata or
  garbage.
- **Transport.** The share URL carries the token in the **fragment** (`/share#t=...`): a
  fragment is never sent to the server, so it cannot land in access logs, `Referer` or proxy
  logs. The share page POSTs it to the host (grant exchange), which sets a scoped session
  cookie for that one document+role, then the page cleans the fragment from the address bar.
  No token ever appears in a query string.
- **Use.** Exchange success opens the document shell; the shell's session request carries the
  scoped cookie and gets a normal collab JWT with the grant's role — the role is decided by
  the server from stored grant state, never by a client-supplied `?view` parameter. `edit`
  behaves as today's co-editing; `view` is the engine-level refusal the collab server already
  enforces per operation (`claims.permits`). An `edit` grant may download the current file; a
  `view` grant may not; history/restore are owner-only for everyone.
- **Rotate.** A new token replaces the old: the old link stops exchanging immediately.
- **Revoke.** The grant is deleted: exchange and **new** collab sessions are refused
  immediately. A WebSocket that is already open **stays open until it disconnects** — this is
  the documented limitation, and it is ADR-012's boundary, not an oversight: the collab
  server holds no per-document state and cannot be told "kick client X" without growing a
  protocol and a permission surface this scope deliberately avoids (OQ5 default: no
  immediate kick). The product must not claim "thu hồi tức thì" — the share dialog says new
  connections are blocked and existing ones end on disconnect.
- **Failure modes.** Expired, revoked, wrong-document or malformed grants all get the same
  generic refusal — no 404-vs-403 distinction that would tell an outsider the document
  exists. The share page renders a calm "link này không còn hiệu lực" with no document name.

## Session-token separation

`OPENCALC_SHARED_SECRET` (HS256 signing of collab JWTs) and `OPENCALC_OWNER_SECRET` both use
mounted `_FILE` secrets in deployment; compose passes file paths only, never values. Host,
collab and optional WOPI read the signing key through `casual-calc-secrets::env_secret`, and
refuse ambiguous inline+file configuration. `OPENCALC_OWNER_SECRET_FILE` is in the host's
literal `SECRET_FILES` list so a misspelling is named in the log. Owner sessions use a
purpose-derived key (the owner secret); share exchanges are checked against grant state — no
key is shared across purposes, so rotating one never silently invalidates the other.

## What this does not change

Formula syntax, workbook semantics, the calc engine, crate/package names, the collab wire
contract and `PROTOCOL_VERSION`. MCP keeps its stdio/file-root security model. SHEET-11
opens guest access through an outbound Cloudflare Tunnel, not an inbound host port: Cloudflare
Access guards the owner hostname; a separate guest hostname reaches only the share surface.
DNS/TLS and Access policy are owner-controlled deployment gates.

## How it gets verified

- A request without owner session or grant is refused on `/`, list, create, upload, document
  shell, session, download, versions, restore, admin — and the refusal does not leak document
  existence (`owner_access_*` host tests).
- Wrong secret refused generically; repeated attempts hit the rate limit; owner mutations
  reject cross-origin/CSRF; cookie flags asserted (`owner_access_*`).
- Owner hostname `sheet.quoc.app` is guarded by Cloudflare Access (unauthenticated requests get 302); only after that edge gate does the pinned owner proxy peer `192.168.33.4/32` carry owner authority.
- ProDesk runs two physically separate compose networks so the trusted peer can never point at the guest listener regardless of IPAM order (2026-11-24 incident: `proxy-guest` raced into the pinned owner IP on a shared subnet): `owner-net 192.168.33.0/24` holds the owner proxy `.4` (the trusted peer, only after Cloudflare Access admits the request), and `guest-net 192.168.34.0/24` holds `proxy-guest` `.4`, deliberately untrusted. Host `.2` and collab `.3` join both.
- Both ProDesk listeners forward `X-Forwarded-Proto https` (the tunnel hop is plain HTTP), so the host derives `wss://sheets.quoc.app/collab` for guests and `wss://sheet.quoc.app/collab` for the owner — an HTTPS page connecting to `ws://` was refused by browsers as mixed content before this.
- Guest hostname `sheets.quoc.app` is served by the untrusted guest proxy. It returns 404 for owner home/list/admin/upload/share-management routes and allows only the share/document/editor/font/collab surface; host still enforces scoped grants.
- The tunnel is outbound-only; origins bind to ProDesk loopback. Signing key and owner secret are mounted `_FILE`; `docker inspect` exposes paths, not values.
- A minted grant exchanges once, opens exactly its document, gets its role from the server;
  rotate/revoke stops exchange and new sessions; revoked and invalid links look identical
  (`share_grant_*`, `token_*`).
- `git ls-files` shows no `.private` grant state tracked while workbook `.xlsx`/`.json` stay
  tracked; a grant sidecar next to a workbook does not break the integrity report.
- MCP `create_workbook` writes a host-compatible `.xlsx` + `.json` that the owner's recent
  list returns; the list ignores `.versions`/`.part`/`.private` (`document_list_*`,
  `create_workbook_*`).
