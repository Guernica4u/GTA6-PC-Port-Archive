// Should this page ask /api/lab/me who's signed in? Every call is a billed Cloudflare Function run (about a
// million a day in December 2026, nearly all from people who never signed in), so signed-out visitors skip it.
// The API sets a readable cookie, pwlab_in=1, next to the HttpOnly session and clears both together. It holds
// no secret and proves nothing: the API still checks the real session on every call.
const ASKED = 'pwlab_asked';

export const hasSessionHint = () => /(?:^|;\s*)pwlab_in=1(?:;|$)/.test(document.cookie);

// The Lab page. People who signed in before the cookie existed (2026-12-07) don't have it yet, so a browser
// without it asks once; if they're signed in, that answer sets the cookie.
export function shouldAskLab() {
  if (hasSessionHint()) return true;
  try { return localStorage.getItem(ASKED) !== '1'; } catch { return true; }
}
// Call only after a real answer, not after a failed request.
export function labAnswered() {
  try { localStorage.setItem(ASKED, '1'); } catch { /* private mode: it asks again next time */ }
}
