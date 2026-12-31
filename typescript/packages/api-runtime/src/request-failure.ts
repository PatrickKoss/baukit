import {
  isAccountChangedError,
  isApiError,
  isApiUnavailableError,
  isHttpError,
  isNetworkError,
  type ApiError,
  type HttpError,
} from './index.js';

const HTTP_UNAUTHORIZED = 401;
const HTTP_FORBIDDEN = 403;
const HTTP_TOO_MANY_REQUESTS = 429;
const HTTP_BAD_GATEWAY = 502;
const HTTP_UNAVAILABLE = 503;
const HTTP_GATEWAY_TIMEOUT = 504;

/** The reasons that every call can fail for. `retryAt` is in epoch milliseconds, if known. */
export type RequestFailure =
  | { readonly code: 'unavailable'; readonly retryAt: number | undefined }
  | {
      readonly code:
        | 'signed_out'
        | 'account_changed'
        | 'not_allowed'
        | 'too_many_requests'
        | 'no_answer'
        | 'unexpected';
    };

function statusFailure({ status, retryAt }: ApiError | HttpError): RequestFailure {
  switch (status) {
    case HTTP_UNAUTHORIZED:
      return { code: 'signed_out' };
    case HTTP_FORBIDDEN:
      return { code: 'not_allowed' };
    case HTTP_TOO_MANY_REQUESTS:
      return { code: 'too_many_requests' };
    case HTTP_BAD_GATEWAY:
    case HTTP_GATEWAY_TIMEOUT:
      return { code: 'no_answer' };
    case HTTP_UNAVAILABLE:
      return { code: 'unavailable', retryAt };
    default:
      return { code: 'unexpected' };
  }
}

export function requestFailure(error: unknown): RequestFailure {
  if (isAccountChangedError(error)) return { code: 'account_changed' };
  if (isApiUnavailableError(error)) return { code: 'unavailable', retryAt: error.retryAt };
  if (isNetworkError(error)) return { code: 'no_answer' };
  return isApiError(error) || isHttpError(error) ? statusFailure(error) : { code: 'unexpected' };
}
