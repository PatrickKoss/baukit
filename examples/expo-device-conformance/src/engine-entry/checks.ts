import { canonical } from '../check';
import { isPermissionGranted, runGranted } from '../notifications';
import { runConformance } from '../sqlite/conformance';
import { runVectors } from '../vectors';
import type { TestServer } from './server';
import { runAnimationFrames, runTimers, type AnimationTools } from './timing';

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

async function runCheck(check: Check, tools: AnimationTools): Promise<string> {
  switch (check) {
    case 'timers':
      return runTimers();
    case 'animation-frames':
      return runAnimationFrames(tools);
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

/** Prints each step, then the counts of a check that passed or the reason of one that failed. */
export async function finishCheck(
  check: Check,
  progress: AnimationTools['progress'],
  { printResult, printStep }: Pick<TestServer, 'printResult' | 'printStep'>,
): Promise<CheckResult> {
  const reportStep = (step: string): void => {
    printStep(`${check} ${step}`);
  };
  reportStep('starts');
  try {
    const detail = await runCheck(check, { progress, reportStep });
    await printResult(`${check} passed: ${detail}`);
    return { check, passed: true };
  } catch (cause) {
    await printResult(`${check} failed: ${String(cause)}`);
    return { check, passed: false };
  }
}
