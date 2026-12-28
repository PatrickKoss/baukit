import {
  FIRST,
  html,
  json,
  TOKEN_LIFETIME_SECONDS,
  unsignedToken,
} from "./server.mjs";

const SESSION_ID = "session-of-the-first-person";
const SIGNED_IN_MARK = "signed-in-at-the-vendor";

function newToken(issuer) {
  const iat = Math.floor(Date.now() / 1000);
  const exp = iat + TOKEN_LIFETIME_SECONDS;
  return unsignedToken(
    { iss: issuer, sub: FIRST.subject, sid: SESSION_ID, iat, exp },
    "signature",
  );
}

const signInPage = (target) =>
  html(
    `<!doctype html><title>Provider</title><link rel="icon" href="data:,">` +
      `<a href="${target.replaceAll("&", "&amp;")}">${FIRST.name}</a>`,
  );

/** Clerk's SDK puts the address to return to into the fragment, which only a script can read. */
const signInPageOfPortal = () =>
  html(
    `<!doctype html><title>Provider</title><link rel="icon" href="data:,"><a href="/">${FIRST.name}</a>` +
      `<script>const fragment = new URLSearchParams(location.hash.split('?')[1]);` +
      `const back = fragment.get('sign_in_force_redirect_url') ?? '';` +
      `document.querySelector('a').href = '/done?back=' + encodeURIComponent(back);</script>`,
  );

/** The hosted sign-in of WorkOS and the one call of AuthKit that returns tokens. */
class WorkOs {
  #codeChallenge;

  constructor(hostname) {
    this.origins = [`https://${hostname}`];
  }

  answer({ pathname, searchParams }, body) {
    if (pathname === "/user_management/authorize") {
      this.#codeChallenge = searchParams.get("code_challenge");
      const target = new URL(searchParams.get("redirect_uri"));
      target.searchParams.set("code", SIGNED_IN_MARK);
      return signInPage(target.href);
    }
    if (pathname !== "/user_management/authenticate") return undefined;
    const {
      grant_type: grant,
      code,
      refresh_token: refreshToken,
    } = JSON.parse(body);
    const isRedeemed =
      grant === "authorization_code" && code === SIGNED_IN_MARK;
    const isRenewed =
      grant === "refresh_token" && refreshToken === SIGNED_IN_MARK;
    if (this.#codeChallenge === undefined || !(isRedeemed || isRenewed)) {
      return json({ error: "invalid_grant" }, 400);
    }
    return json({
      user: { object: "user", id: FIRST.subject },
      access_token: newToken(this.origins[0]),
      refresh_token: SIGNED_IN_MARK,
    });
  }
}

/** Clerk's account portal and the calls its browser SDK makes to load a session. */
class Clerk {
  #isSignedIn = false;

  constructor(hostname) {
    this.api = `https://${hostname}`;
    this.portal = `https://accounts.${hostname}`;
    this.origins = [this.api, this.portal];
  }

  answer({ origin, pathname, searchParams }) {
    if (origin === this.portal) {
      if (pathname === "/sign-in") return signInPageOfPortal();
      this.#isSignedIn = true;
      return { status: 302, headers: { location: searchParams.get("back") } };
    }
    if (pathname === "/v1/environment") return json(this.#environment());
    if (pathname === "/v1/client") return json({ response: this.#client() });
    if (pathname === `/v1/client/sessions/${SESSION_ID}/tokens`) {
      return json({ object: "token", jwt: newToken(this.api) });
    }
    if (pathname === `/v1/client/sessions/${SESSION_ID}/touch`) {
      return json({ response: this.#session(), client: this.#client() });
    }
    return undefined;
  }

  #environment() {
    return {
      object: "environment",
      auth_config: { object: "auth_config", single_session_mode: true },
      display_config: {
        object: "display_config",
        instance_environment_type: "production",
        sign_in_url: `${this.portal}/sign-in`,
      },
      user_settings: { attributes: {}, social: {}, sign_in: {}, sign_up: {} },
    };
  }

  #client() {
    return {
      object: "client",
      id: "client",
      sessions: this.#isSignedIn ? [this.#session()] : [],
      sign_in: null,
      sign_up: null,
      last_active_session_id: this.#isSignedIn ? SESSION_ID : null,
    };
  }

  #session() {
    const now = Date.now();
    const end = now + TOKEN_LIFETIME_SECONDS * 1000;
    return {
      object: "session",
      id: SESSION_ID,
      status: "active",
      expire_at: end,
      abandon_at: end,
      last_active_at: now,
      last_active_token: { object: "token", jwt: newToken(this.api) },
      user: { object: "user", id: FIRST.subject },
    };
  }
}

export const VENDORS = { clerk: Clerk, workos: WorkOs };

/** Answers every request of the browser to `vendor`, which needs no network and no account. */
export async function serveVendor(context, vendor, appOrigin) {
  const headers = {
    "access-control-allow-origin": appOrigin,
    "access-control-allow-credentials": "true",
    "access-control-allow-headers": "accept, authorization, content-type",
  };
  const isVendor = ({ origin }) => vendor.origins.includes(origin);
  await context.route(isVendor, async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers });
    const reply = vendor.answer(new URL(request.url()), request.postData());
    if (reply === undefined) return route.fulfill({ status: 404, headers });
    return route.fulfill({
      status: reply.status ?? 200,
      headers: { ...headers, ...reply.headers },
      body: reply.data,
    });
  });
}
