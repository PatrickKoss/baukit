import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OidcError } from '@baukit/api-runtime/oidc-error';
import { scheduleTokenRenewal } from './token-renewal.js';

const NOW = 1_000_000;
const EXPIRES_AT = NOW + 120_000;
const EXPIRED = { issuedAt: NOW - 300_000, expiresAt: NOW };
const LONGEST_TIMER_MS = 2 ** 31 - 1;

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW);
});

afterEach(() => {
  vi.useRealTimers();
});

describe('scheduleTokenRenewal', () => {
  it('renews 30 s before expiry and stops after success', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    scheduleTokenRenewal({ expiresAt: EXPIRES_AT, renew });

    await vi.advanceTimersByTimeAsync(89_999);
    expect(renew).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it('reschedules with jittered exponential backoff on a retryable failure', async () => {
    const transient = new OidcError('refresh_failed', { retryable: true, status: 503 });
    const renew = vi
      .fn()
      .mockRejectedValueOnce(transient)
      .mockRejectedValueOnce(new TypeError('Network request failed'))
      .mockResolvedValue('token');
    const onError = vi.fn();
    scheduleTokenRenewal({ ...EXPIRED, renew, onError, random: () => 0.5 });

    await vi.advanceTimersByTimeAsync(0);
    expect(renew).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(499);
    expect(renew).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(999);
    expect(renew).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(3);
    expect(onError).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(600_000);
    expect(renew).toHaveBeenCalledTimes(3);
  });

  it('caps the backoff ceiling at maxDelayMs', async () => {
    const renew = vi.fn().mockRejectedValue(new OidcError('refresh_failed', { retryable: true }));
    scheduleTokenRenewal({ ...EXPIRED, renew, maxDelayMs: 4_000, random: () => 0.999 });

    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(999 + 1_998 + 3_996);
    expect(renew).toHaveBeenCalledTimes(4);
    await vi.advanceTimersByTimeAsync(3_995);
    expect(renew).toHaveBeenCalledTimes(4);
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(5);
  });

  it('stops on a terminal refresh rejection', async () => {
    const renew = vi.fn().mockRejectedValue(new OidcError('refresh_failed', { status: 400 }));
    const onError = vi.fn();
    scheduleTokenRenewal({ ...EXPIRED, renew, onError, random: () => 0 });

    await vi.advanceTimersByTimeAsync(600_000);
    expect(renew).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledTimes(1);
  });

  it('does not retry after cancel', async () => {
    let reject: ((cause: unknown) => void) | undefined;
    const renew = vi.fn(
      () =>
        new Promise((_resolve, rejectRenewal) => {
          reject = rejectRenewal;
        }),
    );
    const onError = vi.fn();
    const cancel = scheduleTokenRenewal({ ...EXPIRED, renew, onError });

    await vi.advanceTimersByTimeAsync(0);
    cancel();
    reject?.(new OidcError('refresh_failed', { retryable: true }));
    await vi.advanceTimersByTimeAsync(600_000);
    expect(renew).toHaveBeenCalledTimes(1);
    expect(onError).not.toHaveBeenCalled();
  });

  it('clears the pending first attempt on cancel', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    const cancel = scheduleTokenRenewal({ expiresAt: EXPIRES_AT, renew });

    cancel();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(renew).not.toHaveBeenCalled();
  });

  it('waits out a delay that is longer than one timer can be', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    const delay = 2 * LONGEST_TIMER_MS + 5_000;
    scheduleTokenRenewal({ issuedAt: NOW, expiresAt: NOW + delay + 30_000, renew });

    await vi.advanceTimersByTimeAsync(delay - 1);
    expect(renew).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it('cancels between the timers of a long delay', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    const expiresAt = NOW + 2 * LONGEST_TIMER_MS;
    const cancel = scheduleTokenRenewal({ issuedAt: NOW, expiresAt, renew });

    await vi.advanceTimersByTimeAsync(LONGEST_TIMER_MS + 1);
    cancel();
    await vi.advanceTimersByTimeAsync(LONGEST_TIMER_MS);
    expect(renew).not.toHaveBeenCalled();
  });

  it('starts halfway when the token lives shorter than twice the lead', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    scheduleTokenRenewal({ issuedAt: NOW, expiresAt: NOW + 40_000, renew });

    await vi.advanceTimersByTimeAsync(19_999);
    expect(renew).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it.each([
    { receipt: 'just now', issuedAt: NOW },
    { receipt: 'at an unknown time', issuedAt: undefined },
  ])('waits 10 s with a token that came $receipt and seems expired', async ({ issuedAt }) => {
    const renew = vi.fn().mockResolvedValue('token');
    const receipt = issuedAt === undefined ? {} : { issuedAt };
    scheduleTokenRenewal({ ...receipt, expiresAt: NOW - 1, renew });

    await vi.advanceTimersByTimeAsync(9_999);
    expect(renew).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it('counts from now when the clock went back since the receipt', async () => {
    const renew = vi.fn().mockResolvedValue('token');
    const issuedAt = NOW + 3_600_000;
    scheduleTokenRenewal({ issuedAt, expiresAt: issuedAt + 300_000, renew });

    await vi.advanceTimersByTimeAsync(269_999);
    expect(renew).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(renew).toHaveBeenCalledTimes(1);
  });
});
