import { canonical } from '../check';
import { isPermissionGranted, runGranted } from '../notifications';
import { runConformance } from '../sqlite/conformance';
import { runVectors } from '../vectors';
import { runAnimationFrames, runTimers } from './timing';

export const CHECKS = [
  'timers',
  'animation-frames',
  'sqlite',
  'hermes-vectors',
  'local-notifications',
] as const;

export type Check = (typeof CHECKS)[number];

declare const HermesInternal: unknown;

function runHermesVectors(): string {
  if (typeof HermesInternal === 'undefined') {
    throw new Error('the JavaScript engine is not Hermes');
  }
  const { notificationPlan, zonedTime } = runVectors();
  const mismatches = [...zonedTime.mismatches, ...notificationPlan.mismatches];
  if (mismatches.length > 0) throw new Error(canonical(mismatches));
  return `${String(zonedTime.passed + notificationPlan.passed)} vectors`;
}

async function runNotifications(): Promise<string> {
  let permission = 'unknown';
  const granted = await isPermissionGranted((status) => {
    permission = status;
  });
  if (!granted) throw new Error(`the notification permission is ${permission}`);
  return canonical(await runGranted());
}

async function runCheck(check: Check): Promise<string> {
  switch (check) {
    case 'timers':
      return runTimers();
    case 'animation-frames':
      return runAnimationFrames();
    case 'sqlite':
      return `${String((await runConformance()).passed)} cases`;
    case 'hermes-vectors':
      return runHermesVectors();
    case 'local-notifications':
      return runNotifications();
  }
}

export interface CheckResult {
  readonly check: Check;
  readonly passed: boolean;
}

/** Hands the counts of a check that passed, or the reason of one that failed, to `print`. */
export async function finishCheck(
  check: Check,
  print: (text: string) => Promise<void>,
): Promise<CheckResult> {
  try {
    const detail = await runCheck(check);
    await print(`${check} passed: ${detail}`);
    return { check, passed: true };
  } catch (cause) {
    await print(`${check} failed: ${String(cause)}`);
    return { check, passed: false };
  }
}
