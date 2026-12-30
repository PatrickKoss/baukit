type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
type SuccessStatus = 200 | 201 | 202 | 204;
type AnswerHeaders = Readonly<Record<string, string>>;

type Immutable<T> = T extends object ? { readonly [Key in keyof T]: Immutable<T[Key]> } : T;

type Operation<Paths, Path extends keyof Paths, M extends Method> =
  Lowercase<M> extends keyof Paths[Path] ? NonNullable<Paths[Path][Lowercase<M>]> : never;

type ConcretePath<Path> = Path extends `${infer Head}{${string}}${infer Tail}`
  ? `${Head}${string}${ConcretePath<Tail>}`
  : Path;

type CallOf<Paths, Path extends keyof Paths, M extends Method> = [
  Operation<Paths, Path, M>,
] extends [never]
  ? never
  : `${M} ${ConcretePath<Path> & string}`;

type SuccessOf<Responses> = {
  [Status in Extract<keyof Responses, SuccessStatus>]: Responses[Status] extends {
    content: { 'application/json': infer Body };
  }
    ? { readonly status: Status; readonly body: Immutable<Body>; readonly headers?: AnswerHeaders }
    : { readonly status: Status; readonly body?: undefined; readonly headers?: AnswerHeaders };
}[Extract<keyof Responses, SuccessStatus>];

/**
 * A method and a path of the API, such as `GET /items` or `DELETE /items/item-1`. `Paths` is the
 * `paths` interface that openapi-typescript writes.
 */
export type ApiCall<Paths> = {
  [Path in keyof Paths]: { [M in Method]: CallOf<Paths, Path, M> }[Method];
}[keyof Paths];

/** An answer that the API document of `Paths` declares for the success of `Call`. */
export type SuccessAnswer<Paths, Call extends ApiCall<Paths>> = {
  [Path in keyof Paths]: {
    [M in Method]: Call extends CallOf<Paths, Path, M>
      ? Operation<Paths, Path, M> extends { responses: infer Responses }
        ? SuccessOf<Responses>
        : never
      : never;
  }[Method];
}[keyof Paths];

/** The body of that answer, for test data that is written apart from the answer. */
export type SuccessBody<Paths, Call extends ApiCall<Paths>> = SuccessAnswer<Paths, Call>['body'];

/** A refusal in the error envelope of the API. */
export interface RefusalAnswer {
  readonly kind: 'refusal';
  readonly status: number;
  readonly body: {
    readonly error: {
      readonly code: string;
      readonly message: string;
      readonly requestId: string;
      readonly details: Readonly<Record<string, unknown>>;
    };
  };
  readonly headers?: AnswerHeaders;
}

/** An answer that breaks the API document on purpose, to test how the app reports it. */
export interface UnreadableAnswer {
  readonly kind: 'unreadable';
  readonly status: number;
  readonly body?: unknown;
  readonly headers?: AnswerHeaders;
}

/** What a stand-in server may answer to `Call`, fixed or from the query of the request. */
export type ApiAnswer<Paths, Call extends ApiCall<Paths>> =
  | SuccessAnswer<Paths, Call>
  | RefusalAnswer
  | UnreadableAnswer
  | ((query: URLSearchParams) => SuccessAnswer<Paths, Call> | RefusalAnswer | UnreadableAnswer);
