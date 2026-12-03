import { isRecord, isString } from '@baukit/type-guards';

export interface SentReport {
  readonly url: string;
  readonly traceId: unknown;
  readonly attributes: Record<string, string>;
}

function entries(value: unknown, key: string): readonly unknown[] {
  const list: unknown = isRecord(value) ? value[key] : undefined;
  return Array.isArray(list) ? (list as readonly unknown[]) : [];
}

function firstRecord(body: unknown): Record<string, unknown> {
  const resource = entries(body, 'resourceLogs')[0];
  const scope = entries(resource, 'scopeLogs')[0];
  const record = entries(scope, 'logRecords')[0];
  if (!isRecord(record)) {
    throw new TypeError('missing log record');
  }
  return record;
}

function stringValue(attribute: unknown): [string, string] | undefined {
  if (!isRecord(attribute) || !isString(attribute['key']) || !isRecord(attribute['value'])) {
    return undefined;
  }
  const value = attribute['value']['stringValue'];
  return isString(value) ? [attribute['key'], value] : undefined;
}

/** Records every report a telemetry client posts. */
export class RecordingFetch {
  readonly reports: SentReport[] = [];

  readonly fetch = (url: string, init: RequestInit): Promise<Response> => {
    if (!isString(init.body)) {
      throw new TypeError('expected a JSON string body');
    }
    const record = firstRecord(JSON.parse(init.body));
    const attributes = Object.fromEntries(
      entries(record, 'attributes').flatMap((attribute) => {
        const pair = stringValue(attribute);
        return pair === undefined ? [] : [pair];
      }),
    );
    this.reports.push({ url, traceId: record['traceId'], attributes });
    return Promise.resolve(new Response('{}', { status: 200 }));
  };
}
