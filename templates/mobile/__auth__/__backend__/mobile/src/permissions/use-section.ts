import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import type { Text, View } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import { permissionFailure } from '@baukit/api-runtime/permissions';
import { useAsyncAction } from '@baukit/async/react';
import { isOneOf } from '@baukit/type-guards';

import type { SectionFailure } from './texts';
import { usePageLeft } from './use-page-left';

export type ButtonRef = RefObject<View | null>;

/** `done` takes the answer and returns what the section says about it, if anything. */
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

interface OpenDialog<Dialog> {
  readonly request: Dialog;
  /** Gets the focus back when the dialog closes. */
  readonly opener: ButtonRef;
}

const perform = (work: () => Promise<void>): Promise<void> => work();

export interface Section<Dialog> {
  readonly dialog: OpenDialog<Dialog> | undefined;
  readonly open: (request: Dialog, opener: ButtonRef) => void;
  readonly close: () => void;
  readonly run: Run;
  readonly saving: boolean;
  readonly failure: SectionFailure | undefined;
  readonly message: string | undefined;
  readonly heading: RefObject<Text | null>;
}

/**
 * One list with its dialog and the change it makes. After a change the list loads again, also after
 * a failure, because a lost answer can hide a change that worked. After a change with a message, and after
 * a failure that no other try can mend, the
 * heading of the list gets the focus, because the pressed button can be gone.
 */
export function useSection<Dialog>(reload: () => void): Section<Dialog> {
  const [dialog, setDialog] = useState<OpenDialog<Dialog>>();
  const [message, setMessage] = useState<string>();
  const [failureOf, setFailureOf] = useState<FailureOf>(() => permissionFailure);
  const [finished, setFinished] = useState(0);
  const heading = useRef<Text>(null);
  const action = useAsyncAction(perform);
  const saving = action.state.status === 'running';

  useEffect(() => {
    if (finished > 0) focusAccessibilityElement(heading);
  }, [finished]);

  const close = useCallback(() => {
    setDialog(undefined);
  }, []);
  usePageLeft(close);

  const open: Section<Dialog>['open'] = (request, opener) => {
    if (!saving) action.reset();
    setMessage(undefined);
    setDialog({ request, opener });
  };

  const run: Run = (change, done, sortFailure = permissionFailure) => {
    const closeDialog = (): void => {
      setDialog((current) => (current === dialog ? undefined : current));
    };
    action.run(async () => {
      setFailureOf(() => sortFailure);
      setMessage(undefined);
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
    heading,
  };
}
