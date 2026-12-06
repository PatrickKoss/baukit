/** Shares one load between callers. A failed load is forgotten, so the next call tries again. */
export class SharedLoad<T> {
  private attempt: Promise<T> | undefined;

  public constructor(private readonly load: () => Promise<T>) {}

  public get(): Promise<T> {
    this.attempt ??= this.load().catch((cause: unknown) => {
      this.attempt = undefined;
      throw cause;
    });
    return this.attempt;
  }
}
