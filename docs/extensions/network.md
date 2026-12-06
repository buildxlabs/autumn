# Network policy

After reading this page you can declare the hosts your extension needs, predict which requests are refused, and understand LAN exceptions, proxies, rate limits and body caps.

All extension HTTP goes through `net`'s outbound guard in `crates/net/src/guard.rs` and `crates/net/src/guarded.rs`. The guard checks the URL before sending, checks every resolved address, and rechecks every redirect hop. There is no filesystem access from an extension.

## Declared hosts

`permissions.hosts` in the manifest is the allowlist. Each entry is either an exact host or a wildcard:

| Pattern          | Matches                                                             |
| ---------------- | ------------------------------------------------------------------- |
| `subsplease.org` | That host only, case-insensitively, with one trailing dot stripped. |
| `*.example.com`  | Any subdomain at any depth (`api.example.com`, `a.b.example.com`).  |
| `93.184.216.34`  | That IP literal.                                                    |

A wildcard never matches its apex (`example.com`) and a bare `*` is refused. A wildcard must sit under a registrable domain, so `*.com` is refused too. Ports, paths, credentials and schemes are not part of a pattern: `example.com:443`, `https://example.com` and `user@example.com` are all invalid. An empty array is allowed for an extension that makes no requests.

A host that is not covered is refused with `autumn.http.fetch: blocked: <host> is not a declared host`.

## Blocked names and addresses

These are refused even when declared:

- URLs whose scheme is not `http` or `https`.
- `localhost`, `*.localhost` and `*.local` names.
- Loopback addresses (`127.0.0.0/8`, `::1`).
- Private addresses (`10.0.0.0/8`, `100.64.0.0/10`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`).
- Link-local addresses (`169.254.0.0/16`, `fe80::/10`), which include cloud metadata endpoints.
- Multicast (`224.0.0.0/4`, `ff00::/8`), and every other reserved, documentation, benchmarking or special-purpose block in the IANA tables (`0.0.0.0/8`, `192.0.0.0/24`, `192.0.2.0/24`, `198.18.0.0/15`, `198.51.100.0/24`, `203.0.113.0/24`, `240.0.0.0/4`, and the IPv6 equivalents).

IPv4-mapped, IPv4-compatible, NAT64 and 6to4 addresses are unpacked and the embedded IPv4 address is classified. A name is also checked after DNS resolution: if any answer is blocked, the request is refused.

The reason appears in the error as `is a local name`, `is a loopback address`, `is a private address`, `is a link-local address`, `is a multicast address` or `is a reserved address`.

## Redirects

A request may follow at most **10** redirects. Each hop is checked with the same rules as the original URL, including the declared-host list and the resolved addresses. A redirect to a blocked host or address is refused; the extension sees the same `blocked` error as for the first URL. The response's `url` field is the URL that actually answered.

## LAN host exceptions

The user can approve a LAN host for one extension. An exception is an exact host, an IP literal, `host:port` or `[ipv6]:port`, for example `nas.local`, `192.168.1.5:9117` or `[fd00::5]:8080`. It applies only to that extension. A script never sees the list; it simply finds that its request is allowed.

An exception given by name can reach loopback and private addresses, but never link-local or multicast ones. An IP literal allows that exact address. Without an exception, all of those addresses are blocked.

## Proxies

The app's global outbound proxy applies to extension traffic. Under `socks5://` the whole guard still holds. Under `http://` the proxy resolves target names, so the IP-address check cannot run in the client; scheme, local names, literals, declared hosts and redirects are still enforced. When no proxy is configured, environment proxy variables are explicitly ignored so they cannot route around the resolver.

## Caps, rate limit and 429 lockout

| Rule                               | Value                                                                                                                                |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| Request body                       | At most 1 MiB. Larger gives `too_large`.                                                                                             |
| Response body                      | At most 4 MiB. Larger gives `too_large`.                                                                                             |
| Repository index                   | At most 2 MiB; cached for 15 minutes.                                                                                                |
| Manifest from a manifest URL       | At most 2 MiB.                                                                                                                       |
| Payload fetched from `payload_url` | At most 512 KiB.                                                                                                                     |
| Per-extension rate                 | 30 requests a minute, bursts of 10. Requests over the rate **wait**, they do not fail.                                               |
| 429 lockout                        | The site's `Retry-After` or `X-RateLimit-Reset` delay; 60 s when neither is given. Requests during the lockout raise `rate_limited`. |
| Request timeout                    | 10 s to connect, 30 s for the whole request.                                                                                         |
| Retries                            | None. Extension requests are sent exactly once.                                                                                      |

The per-call cap of 8 requests is separate; the ninth kills the whole call. See [limits-and-errors](limits-and-errors.md).

## Headers and cookies

Hop-by-hop and transport-control headers (`Host`, `Connection`, `Keep-Alive`, `Proxy-Authorization`, `TE`, `Trailer`, `Transfer-Encoding`, `Upgrade`, `Content-Length` and others) are removed. `User-Agent` defaults to `Autumn/<version>`. Response headers are lowercased; repeated values are joined with `", "`.

No cookies are stored between requests. `autumn.http.fetch` returns every raw `Set-Cookie` value in `set_cookies`; send them back yourself in `headers.Cookie` if the site needs a session.
