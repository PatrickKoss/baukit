// Counts the requests the http port answers and publishes them the way a baukit-http service does:
// a status has a series only once a response had it, so a canary gets samples only from real traffic.
/* global ngx -- njs defines ngx in every script: https://nginx.org/en/docs/njs/reference.html#ngx */
const LATENCY_BUCKETS = ['0.05', '+Inf'];
const ANSWERS_BEFORE_FADING = 30;

function answer(r, status, body) {
  ngx.shared.requests.incr(String(status), 1, 0);
  r.return(status, body);
}

function ok(r) {
  answer(r, 200, 'baukit e2e echo\n');
}

function fail(r) {
  answer(r, 500, 'baukit e2e echo fails\n');
}

function fade(r) {
  const healthy = ngx.shared.requests.get('200') || 0;
  if (healthy < ANSWERS_BEFORE_FADING) {
    ok(r);
  } else {
    fail(r);
  }
}

function metrics(r) {
  const counts = ngx.shared.requests.items();
  const total = counts.reduce((sum, entry) => sum + entry[1], 0);
  const lines = ['baukit_e2e_echo_up{namespace="spoofed"} 1'];
  counts.forEach((entry) => lines.push(`http_requests_total{status="${entry[0]}"} ${entry[1]}`));
  LATENCY_BUCKETS.forEach((le) =>
    lines.push(`http_request_duration_seconds_bucket{le="${le}"} ${total}`),
  );
  r.return(200, `${lines.join('\n')}\n`);
}

export default { ok, fail, fade, metrics };
