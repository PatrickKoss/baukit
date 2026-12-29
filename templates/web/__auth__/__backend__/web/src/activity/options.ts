interface ActivityPageOptions {
  /**
   * Whether the end of the list offers to ask for archived entries. Turn it on when the backend has the
   * audit archive and mounts its request routes.
   */
  readonly archive: boolean;
}

export const ACTIVITY_PAGE: ActivityPageOptions = { archive: false };
