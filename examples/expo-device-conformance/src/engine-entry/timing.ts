import { Animated } from 'react-native';

const TIMEOUT_DELAYS_MS = [0, 200, 3000];
const INTERVAL_MS = 100;
const INTERVAL_TICKS = 5;
const FRAMES = 30;
const FASTEST_FRAMES_MS = 150;
const ANIMATION_MS = 300;
const EARLY_MS = 10;
const LATE_MS = 2000;

function checkElapsed(name: string, startedAt: number, expectedMs: number): string {
  const elapsed = Math.round(performance.now() - startedAt);
  if (elapsed < expectedMs - EARLY_MS || elapsed > expectedMs + LATE_MS) {
    throw new Error(`${name} took ${String(elapsed)} ms, expected ${String(expectedMs)} ms`);
  }
  return `${name} ${String(elapsed)} ms`;
}

async function timeout(delayMs: number): Promise<string> {
  const startedAt = performance.now();
  await new Promise<void>((resolve) => {
    setTimeout(resolve, delayMs);
  });
  return checkElapsed(`setTimeout(${String(delayMs)})`, startedAt, delayMs);
}

async function interval(): Promise<string> {
  const startedAt = performance.now();
  await new Promise<void>((resolve) => {
    let ticks = 0;
    const timer = setInterval(() => {
      ticks += 1;
      if (ticks < INTERVAL_TICKS) return;
      clearInterval(timer);
      resolve();
    }, INTERVAL_MS);
  });
  return checkElapsed('setInterval', startedAt, INTERVAL_MS * INTERVAL_TICKS);
}

export async function runTimers(): Promise<string> {
  return (await Promise.all([...TIMEOUT_DELAYS_MS.map(timeout), interval()])).join(', ');
}

async function frames(): Promise<string> {
  const startedAt = performance.now();
  for (let frame = 0; frame < FRAMES; frame += 1) {
    await new Promise<void>((resolve) => {
      requestAnimationFrame(() => {
        resolve();
      });
    });
  }
  return checkElapsed(`${String(FRAMES)} frames`, startedAt, FASTEST_FRAMES_MS);
}

async function nativeAnimation(): Promise<string> {
  const startedAt = performance.now();
  const finished = await new Promise<boolean>((resolve) => {
    Animated.timing(new Animated.Value(0), {
      toValue: 1,
      duration: ANIMATION_MS,
      useNativeDriver: true,
    }).start((result) => {
      resolve(result.finished);
    });
  });
  if (!finished) throw new Error('the native animation was interrupted');
  return checkElapsed('native animation', startedAt, ANIMATION_MS);
}

export async function runAnimationFrames(): Promise<string> {
  return `${await frames()}, ${await nativeAnimation()}`;
}
