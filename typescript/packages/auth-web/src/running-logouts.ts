interface RunningLogout {
  readonly subject: string | undefined;
  readonly isEnded: () => boolean;
  readonly result: Promise<boolean>;
}

export interface LogoutStart {
  /** The account that signs out. */
  readonly subject: string | undefined;
  /** Ends the session and calls `onEnded` once the backend did so. */
  readonly end: (onEnded: () => void) => Promise<boolean>;
}

export interface SessionView {
  /** Whether this browser holds the session of another account than `subject`. */
  readonly replaced: (subject: string | undefined) => boolean;
  readonly hasSession: () => boolean;
}

/** Gives a second logout of the same account the result of the one that runs. */
export class RunningLogouts {
  private running: RunningLogout | undefined;

  public constructor(private readonly session: SessionView) {}

  public run({ subject, end }: LogoutStart): Promise<boolean> {
    const { running } = this;
    if (running !== undefined && !this.session.replaced(running.subject)) {
      if (!running.isEnded()) return running.result;
      if (!this.session.hasSession()) return Promise.resolve(false);
    }
    let isEnded = false;
    const onEnded = () => {
      isEnded = true;
    };
    const result = end(onEnded).finally(() => {
      if (this.running?.result === result) this.running = undefined;
    });
    this.running = { subject, isEnded: () => isEnded, result };
    return result;
  }
}
