// GET /traced?collector=<IPv4> with a W3C traceparent sends one server span, child of the caller's
// span, to the collector's OTLP/HTTP port. The span leaves from this pod's IP, so the collector's
// k8sattributes processor can name the pod's workload. tests/canary checks that in Tempo.
const OTLP_HTTP_PORT = 4318;
const SERVER_SPAN_KIND = 2;
const SPAN_ID_HEX_DIGITS = 16;
const TRACEPARENT = /^00-([0-9a-f]{32})-([0-9a-f]{16})-[0-9a-f]{2}$/;
const IPV4 = /^\d{1,3}(\.\d{1,3}){3}$/;

function spanId() {
    let id = "";
    while (id.length < SPAN_ID_HEX_DIGITS) {
        id += Math.floor(Math.random() * 16).toString(16);
    }
    return id;
}

function nanos(millis) {
    return String(millis) + "000000";
}

function stringAttribute(key, value) {
    return { key: key, value: { stringValue: value } };
}

async function handle(r) {
    const parent = TRACEPARENT.exec(r.headersIn.traceparent || "");
    const collector = r.args.collector || "";
    if (!parent || !IPV4.test(collector)) {
        r.return(400, "send a sampled traceparent and ?collector=<IPv4>\n");
        return;
    }
    const start = Date.now();
    const span = {
        traceId: parent[1],
        spanId: spanId(),
        parentSpanId: parent[2],
        name: "GET /traced",
        kind: SERVER_SPAN_KIND,
        startTimeUnixNano: nanos(start),
        endTimeUnixNano: nanos(Date.now()),
        attributes: [stringAttribute("http.route", "/traced")],
    };
    const body = {
        resourceSpans: [{
            resource: {
                attributes: [
                    stringAttribute("service.name", "e2e-echo-api"),
                    stringAttribute("deployment.environment.name", "local"),
                ],
            },
            scopeSpans: [{ scope: { name: "baukit-e2e-echo" }, spans: [span] }],
        }],
    };
    try {
        const reply = await ngx.fetch(`http://${collector}:${OTLP_HTTP_PORT}/v1/traces`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(body),
        });
        r.return(reply.ok ? 200 : 502, `collector answered ${reply.status}\n`);
    } catch (error) {
        r.return(502, `collector unreachable: ${error}\n`);
    }
}

export default { handle };
