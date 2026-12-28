import { useCallback, useEffect, useState, type RefObject } from 'react';
import { permissionFailure } from '@baukit/api-runtime/permissions';
import { useAsyncAction } from '@baukit/async/react';

import type { SectionFailure } from './texts';

/** `done` takes the answer and returns what the status line says about it, if anything. */
type Run = <T>(
  change: () => Promise<T>,
  done: (answer: T) => string | undefined,
  createsToken?: boolean,
) => void;

function sectionFailure(error: unknown, createsToken: boolean): SectionFailure {
  const failure = permissionFailure(error);
  return createsToken && failure.code === 'no_answer' ? { code: 'token_may_exist' } : failure;
}

const perform = (work: () => Promise<void>): Promise<void> => work();

export interface Section<Dialog> {
  readonly dialog: Dialog | undefined;
  readonly open: (dialog: Dialog) => void;
  readonly close: () => void;
  readonly run: Run;
  readonly saving: boolean;
  readonly failure: SectionFailure | undefined;
  readonly message: string;
}

/**
 * One list with its dialog and the change it makes. After a change the list loads again, also after
 * a failure, because a lost answer can hide a change that worked. After a change with a message the
 * `heading` of the list gets the focus, because the pressed button can be gone.
 */
export function useSection<Dialog>(
  reload: () => void,
  heading: RefObject<HTMLHeadingElement | null>,
): Section<Dialog> {
  const [dialog, setDialog] = useState<Dialog>();
  const [message, setMessage] = useState('');
  const [creatingToken, setCreatingToken] = useState(false);
  const [finished, setFinished] = useState(0);
  const action = useAsyncAction(perform);
  const saving = action.state.status === 'running';

  useEffect(() => {
    if (finished > 0) heading.current?.focus();
  }, [finished, heading]);

  const close = useCallback(() => {
    setDialog(undefined);
  }, []);

  const open = (next: Dialog): void => {
    if (!saving) action.reset();
    setMessage('');
    setDialog(next);
  };

  const run: Run = (change, done, createsToken = false) => {
    action.run(async () => {
      setCreatingToken(createsToken);
      try {
        const text = done(await change());
        setDialog((current) => (current === dialog ? undefined : current));
        if (text !== undefined) {
          setMessage(text);
          setFinished((count) => count + 1);
        }
      } finally {
        reload();
      }
    });
  };

  return {
    dialog,
    open,
    close,
    run,
    saving,
    failure:
      action.state.status === 'failed'
        ? sectionFailure(action.state.error, creatingToken)
        : undefined,
    message,
  };
}
