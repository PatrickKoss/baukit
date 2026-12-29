import { useCallback, useEffect, useState, type RefObject } from 'react';
import { permissionFailure } from '@baukit/api-runtime/permissions';
import { useAsyncAction } from '@baukit/async/react';
import { isOneOf } from '@baukit/type-guards';

import type { SectionFailure } from './texts';

/** `done` takes the answer and returns what the status line says about it, if anything. */
type Run = <T>(
  change: () => Promise<T>,
  done: (answer: T) => string | undefined,
  failureOf?: (error: unknown) => SectionFailure,
) => void;

type FailureOf = (error: unknown) => SectionFailure;

/** After these the same change can never work. */
const isFinal = isOneOf<SectionFailure['code']>([
  'action_outdated',
  'already_approved',
  'already_rejected',
  'no_longer_waits',
]);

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
 * a failure, because a lost answer can hide a change that worked. After a change with a message, and after
 * a failure that no other try can mend, the
 * `heading` of the list gets the focus, because the pressed button can be gone.
 */
export function useSection<Dialog>(
  reload: () => void,
  heading: RefObject<HTMLHeadingElement | null>,
): Section<Dialog> {
  const [dialog, setDialog] = useState<Dialog>();
  const [message, setMessage] = useState('');
  const [failureOf, setFailureOf] = useState<FailureOf>(() => permissionFailure);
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

  const run: Run = (change, done, sortFailure = permissionFailure) => {
    const closeDialog = (): void => {
      setDialog((current) => (current === dialog ? undefined : current));
    };
    action.run(async () => {
      setFailureOf(() => sortFailure);
      setMessage('');
      try {
        const text = done(await change());
        closeDialog();
        if (text !== undefined) {
          setMessage(text);
          setFinished((count) => count + 1);
        }
      } catch (error) {
        if (isFinal(sortFailure(error).code)) {
          closeDialog();
          setFinished((count) => count + 1);
        }
        throw error;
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
      action.state.status === 'failed' ? failureOf(action.state.error) : undefined,
    message,
  };
}
