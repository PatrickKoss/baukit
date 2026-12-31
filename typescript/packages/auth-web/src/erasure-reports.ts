import {
  readErasedProfile,
  readStoredJson,
  type BrowserSessionEnvironment,
} from './browser-session-support.js';
import { SessionListeners, tell, type ErasedProfile } from './session-events.js';

/** Longer than the app needs to store which local data has to go. */
export const HAND_OVER_MS = 30_000;

/**
 * The erased profiles that the app hears about. This tab stores the one that ended its session before it
 * forgets the account, so a page that closes too early hears it again at the next start.
 */
export class ErasureReports {
  private readonly listeners = new SessionListeners<ErasedProfile>();
  private readonly key: string;

  public constructor(
    private readonly storage: BrowserSessionEnvironment['localStorage'],
    prefix: string,
  ) {
    this.key = `${prefix}:erased`;
  }

  /** Tells the listener also what an earlier page could not finish. */
  public add(listener: (erased: ErasedProfile) => void): () => void {
    const remove = this.listeners.add(listener);
    const stored = this.storage.getItem(this.key);
    const erased = readErasedProfile(readStoredJson(stored));
    if (erased !== undefined) tell(listener, erased);
    if (stored !== null) this.forgetLater(stored);
    return remove;
  }

  public notify(erased: ErasedProfile): void {
    this.listeners.notify(erased);
  }

  /**
   * Call it before the account goes from the storage. Without an account the app reports its own deletion,
   * which has its own mark.
   */
  public keep(erased: ErasedProfile | undefined): void {
    if (erased?.account === undefined) return;
    const stored = JSON.stringify(erased);
    try {
      this.storage.setItem(this.key, stored);
    } catch {
      // A full storage must not keep the erased account signed in.
      return;
    }
    this.forgetLater(stored);
  }

  private forgetLater(stored: string): void {
    setTimeout(() => {
      if (this.storage.getItem(this.key) === stored) this.storage.removeItem(this.key);
    }, HAND_OVER_MS);
  }
}
