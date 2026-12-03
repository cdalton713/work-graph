// The page state (server/admin.ts `pageStates`) that a page of a session sends with each request. A test that acts as
// a page uses it: the server refuses a write of a session cookie without it.
import { pageStates, SELF_VIEW, VIEW_STATE_HEADER } from "../admin.ts";

/** The session ID in a `__Host-wg_session` cookie header, or null. */
export function sessionIdOf(cookie: string | undefined): string | null {
  const value = cookie?.split(/;\s*/).find((part) => part.startsWith("__Host-wg_session="))?.slice("__Host-wg_session=".length);
  if (!value) return null;
  const signed = decodeURIComponent(value);
  try {
    const id: unknown = JSON.parse(Buffer.from(signed.slice(0, signed.lastIndexOf(".")), "base64url").toString("utf8")).id;
    return typeof id === "string" ? id : null;
  } catch {
    return null;
  }
}

/**
 * The headers with the page state of the account itself added, when they carry a session cookie, no coordinator
 * token and no page state of their own.
 */
export function withPageState(secret: string, headers: Record<string, string>): Record<string, string> {
  const session = sessionIdOf(headers.cookie);
  if (!session || headers.authorization || VIEW_STATE_HEADER in headers) return headers;
  return { ...headers, [VIEW_STATE_HEADER]: pageStates(secret).make(session, SELF_VIEW) };
}
