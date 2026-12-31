/**
 * How far the deletion of an account got. `asked`: the request may or may not have reached the server.
 * `confirmed`: the server answered that the account is erased.
 */
export type ProfileErasureStage = 'asked' | 'confirmed';

/** Durable per-subject mark that outlives a crash between the server erase and the local erase. */
export interface ProfileErasureMarkerStore {
  /** `asked` never replaces `confirmed`. */
  mark(subject: string, stage: ProfileErasureStage): Promise<void>;
  /** A mark that an older version stored without a stage is `asked`. */
  stageOf(subject: string): Promise<ProfileErasureStage | undefined>;
  clear(subject: string): Promise<void>;
}

/** Durable text storage. `get` returns `null` when nothing is stored. */
export interface ErasureMarkerStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

const CONFIRMED: ProfileErasureStage = 'confirmed';

/** Keeps the marks in a key-value storage of the device. */
export class StoredProfileErasureMarkers implements ProfileErasureMarkerStore {
  private readonly pending = new Map<string, Promise<void>>();

  public constructor(
    private readonly storage: ErasureMarkerStorage,
    /** The storage key of a subject. Digest the subject when the key can be read by others. */
    private readonly keyOf: (subject: string) => string | Promise<string>,
  ) {}

  public async mark(subject: string, stage: ProfileErasureStage): Promise<void> {
    const key = await this.keyOf(subject);
    return this.enqueue(key, async () => {
      if (stage !== CONFIRMED && (await this.storage.get(key)) === CONFIRMED) return;
      await this.storage.set(key, stage);
    });
  }

  public async stageOf(subject: string): Promise<ProfileErasureStage | undefined> {
    const stored = await this.storage.get(await this.keyOf(subject));
    if (stored === null) return undefined;
    return stored === CONFIRMED ? CONFIRMED : 'asked';
  }

  public async clear(subject: string): Promise<void> {
    const key = await this.keyOf(subject);
    return this.enqueue(key, () => this.storage.delete(key));
  }

  private enqueue(key: string, work: () => Promise<void>): Promise<void> {
    const previous = this.pending.get(key) ?? Promise.resolve();
    const run = previous.then(work);
    const settled = run.then(
      () => undefined,
      () => undefined,
    );
    this.pending.set(key, settled);
    void settled.then(() => {
      if (this.pending.get(key) === settled) this.pending.delete(key);
    });
    return run;
  }
}

/** For tests. The marks are gone when the process ends. */
export class InMemoryProfileErasureMarkers extends StoredProfileErasureMarkers {
  public constructor(marks = new Map<string, string>()) {
    super(
      {
        get: (key) => Promise.resolve(marks.get(key) ?? null),
        set: (key, value) => Promise.resolve(void marks.set(key, value)),
        delete: (key) => Promise.resolve(void marks.delete(key)),
      },
      (subject) => subject,
    );
  }
}
