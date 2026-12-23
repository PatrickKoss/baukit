import { useSyncExternalStore } from 'react';
import { Keyboard } from 'react-native';

function subscribe(onChange: () => void): () => void {
  const shown = Keyboard.addListener('keyboardDidShow', onChange);
  const hidden = Keyboard.addListener('keyboardDidHide', onChange);
  return () => {
    shown.remove();
    hidden.remove();
  };
}

function isOpen(): boolean {
  return Keyboard.isVisible();
}

function isOpenOnServer(): boolean {
  return false;
}

/**
 * Whether the software keyboard is open, also when it opened before this
 * component mounted. React Native Web reports no keyboard, so it stays false there.
 */
export function useKeyboardOpen(): boolean {
  return useSyncExternalStore(subscribe, isOpen, isOpenOnServer);
}
