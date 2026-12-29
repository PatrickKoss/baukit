import { useEffect, useState } from 'react';
import { ignoreFailure } from '@baukit/async';
import { requireOptionalNativeModule } from 'expo';

interface RecentAppsPicture {
  readonly setHidden: (hidden: boolean) => Promise<void>;
}

const LEAVE_ANIMATION_MS = 1000;

let secretsOnScreen = 0;

function nativePicture(): RecentAppsPicture {
  const picture = requireOptionalNativeModule<RecentAppsPicture>('RecentAppsPicture');
  if (picture === null) throw new Error('This build of the app has no module RecentAppsPicture.');
  return picture;
}

async function hidePicture(): Promise<void> {
  secretsOnScreen += 1;
  await nativePicture().setHidden(true);
}

async function showPicture(): Promise<void> {
  secretsOnScreen -= 1;
  if (secretsOnScreen === 0) await nativePicture().setHidden(false);
}

function showPictureOnceDrawnWithoutSecret(): void {
  setTimeout(() => {
    requestAnimationFrame(() => {
      void ignoreFailure(showPicture(), 'The app stays hidden in the list of recent apps.');
    });
  }, LEAVE_ANIMATION_MS);
}

/**
 * Hides the app's picture in the list of recent apps while the calling component is mounted. Returns
 * whether the window has the mark, and a secret may be drawn only then: React Native draws nothing
 * after Android pauses the app, so covering the secret at that moment is too late. The mark outlives
 * the component until the page is drawn without it. React Native stops timers and animation frames
 * while the app is paused, so the mark never goes before the app is back in front.
 */
export function useHiddenFromRecentApps(): boolean {
  const [isHidden, setIsHidden] = useState(false);
  useEffect(() => {
    let isMounted = true;
    const marked = hidePicture().then(() => {
      if (isMounted) setIsHidden(true);
    });
    void ignoreFailure(marked, 'The secret stays covered and can still be copied.');
    return () => {
      isMounted = false;
      showPictureOnceDrawnWithoutSecret();
    };
  }, []);
  return isHidden;
}
