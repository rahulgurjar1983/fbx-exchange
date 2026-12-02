# Plan 1zl: the page's files after an upgrade of the front

Status: draft plan, 2026-12-02. Risk tier B: the front's Caddyfiles, its image build and the page
checks; no exchange code changes. Source: the design release rehearsal of 2026-12-01
(`~/claude/fbx-next/design-review-2026-11-18/p5-design-gate/gate1.log`, lines 48-52).

## 1. Problem

The front serves the page with `ETag` and `Last-Modified` and no `Cache-Control`. A browser then
keeps `app.css` and `app.js` fresh by a heuristic, 10% of the file's age (RFC 9111 4.2.2). After an
upgrade, an ordinary reload fetched the new `index.html` and took the old `app.css` from the cache
(`transferSize` 0): the new design without its colour tokens. A hard reload fixed it.

Measured in Chromium (the page check's Playwright image, a server with `Last-Modified` 30 days
old; `~/claude/fbx-next/design-review-2026-11-18/front-cache-spike.txt`):

| Headers on the old release | Ordinary reload after the swap | New tab or new navigation |
|---|---|---|
| no `Cache-Control` | new HTML, OLD CSS and JS | OLD HTML, OLD CSS and JS, no request sent |
| `Cache-Control: no-cache` and `?v=` URLs | new HTML, CSS and JS | new HTML, CSS and JS |

## 2. Rule

1. Every file of the site (HTML, CSS, JS, icons) is answered with `Cache-Control: no-cache`, in
   every Caddyfile that serves the site: `deploy/front/Caddyfile` and
   `deploy/aws/Caddyfile.pilot.j2`. The browser revalidates each use; the `ETag` makes an
   unchanged file a 304. The `header` block is the site `handle`'s, so the 304 and a 404 for a
   missing file carry `no-cache` too; `/v1/*` and `/auth/*` are the `@api` handle and keep the
   exchange's and Kratos's own header (`no-store` on the session's answers, checked by `headers`
   in `browser.py`).
2. `index.html` names each file of the site it loads as `/<path>?v=<sha256 of the file>`. The
   front's image build writes these (`deploy/front/fingerprint.sh`, in a build stage of
   `deploy/front/Dockerfile`); the source `index.html` keeps plain paths. A reference to a file
   the site does not hold fails the build. A copy cached before this fix is under the plain URL,
   so the new page never asks for it.
3. The build is strict (review round 2). It handles one form only: `href="/<file>"` or
   `src="/<file>"` in `index.html`, double quotes, a path from the site's root, no query or
   fragment. Every other `href`, `src`, `srcset`, `poster`, `action`, `formaction`, `data`,
   `background` or `xlink:href` attribute in `index.html` fails the build and names itself; so do
   `url(` or `@import` in `app.css`, `import`, `importScripts` or a `Worker` in `app.js`, and the
   name of any site file appearing in `app.css`, `app.js` or elsewhere in `index.html`. A site
   file whose name is outside `[A-Za-z0-9._/-]` fails the build, so no name needs escaping. A
   second run on its own output fails ("already names a file with ?v=") and changes nothing.
   Not caught: a URL that `app.js` builds from pieces at run time.

Caddy's `file_server` ignores the query, so `/app.css` and every check that fetches a plain path
keep working. The CSP (`default-src 'self'`) allows the same-origin URLs with a query. `/` is
still `index.html` by `file_server`.

## 3. Existing tools considered (searched 2026-12-02)

| Tool | Why not used |
|---|---|
| Content-hashed file names from Vite, webpack or esbuild | The test page has no build step and no Node (decision of 2026-11-11: the test page stays plain JS). Renaming files would also break every check and the pilot smoke that fetch `/app.js`, `/app.css` and `/vendor/qrcode.js` |
| Caddy `templates` with Sprig `sha256sum` | Hashes each file on each request, puts template syntax in the source `index.html` that `page_logo.py` reads, and drops the static `ETag` |
| `Clear-Site-Data: "cache"` | Clears the whole origin's cache on each answer that carries it; no answer is asked only by old pages |

The standard pattern (HTML `no-cache`, assets under a URL that changes with their content) is kept;
the hash is the query form, written by `sha256sum` and `sed` in the image build.

## 4. A page left open across the upgrade

It does not need to notice the release for this fix. Its HTML, CSS and JS are already in memory
and belong to one release; `app.js` loads no other file of the site after start (its only
`fetch` is the API). Whether an old page may keep talking to a new API is the API's
compatibility rule, not a cache question. Not built.

## 5. What this cannot fix

A browser holding an `index.html` from a release before this fix that is still fresh by the
heuristic sends no request on a new navigation: it shows that old release, whole and consistent
(its own CSS and JS), until the heuristic runs out or the user reloads. An ordinary reload then
shows the new release with its own files. The check records which release that tab shows and
requires only that its CSS and JS match its HTML.

Caddy's `ETag` is the file's modification time in nanoseconds and its size, both in base 36, not
its content: the rehearsal's `"dn8a0dv2ehhc321"` is 1796014515 s (2026-11-30 04:55:15Z) and 3961
bytes (`python3 -c "print(int('dn8a0dv2ehhc',36)/1e9, int('321',36))"`). Two releases whose file
has the same time and size answer a revalidation with 304 and keep the old copy. So `no-cache`
alone is not enough: the check's releases a and b have equal times and sizes on purpose, and a
build without rule 2 fails its reload and new tab
(`~/claude/fbx-next/design-review-2026-11-18/front-cache-wrong2-no-fingerprint.txt`). The `?v=`
URLs cover the CSS, JS and icons. `index.html` itself is rewritten in the build, so its time is
the build's.

## 6. Checks

| Check | Where | Red without |
|---|---|---|
| C1 old release before this fix, ordinary reload after the swap: `--color-bg` and the `app.js` marker are the new release's | `check/page_e2e.py cache-check` (`cache_browser.py`) | rule 2 |
| C2 a release with this fix, ordinary reload and a new tab after the swap: the new release's CSS and JS | same | rule 1 (new tab) |
| C3 each `?v=` equals the sha256 of the file served at that path; every site file is `no-cache`, also a 304 and a 404 | same, and `headers` in `browser.py` | rules 1, 2 |
| C4 `/vendor/qrcode.js` is loaded as `?v=<its pinned sha256>` | `funds_browser.py` | rule 2 |
| C5 the pilot Caddyfile: `/` is the fingerprinted `index.html`, each site file `no-cache`, also on a 304 to its `ETag` and on a 404; `/v1` and `/auth` gain nothing | `check/pilot_front.py` 2.3, 2.4 | rules 1, 2 |
| C6 the real site is fingerprinted and nothing else changes; 24 planted forms each fail the build, naming the reference, and leave `index.html` as it was | `check/front_fingerprint_selftest.py` | rule 3 |

The swap: two fronts built by the real Dockerfile from copies of `deploy/front` (release a and b,
each with one appended `--color-bg` value and an `app.js` marker), plus a fixture of the release
before this fix (`check/page_e2e/cache_old`, the old Caddyfile's page headers). All file times
are set to half the run's Unix time (about 28 years back), so the heuristic keeps them fresh for
years whatever the date. Before the swap the check proves the browser cached the old release:
another tab takes `/app.css` and `/app.js` with resource timing `transferSize` 0; if not, it
fails hard, since the swap would then prove nothing. Fronts share one network namespace, so the origin
`http://127.0.0.1:8081` never changes; the host waits for Caddy's `serving initial configuration`
line, not a timer.

Rollout: no step beyond the front image. The pilot's Caddyfile is rendered from the template by
`pilot.yml` and `push-images.sh`, so it must ship with the image that carries `fingerprint.sh`.
