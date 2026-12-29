import { useState, type ReactElement } from 'react';
import { useHeldParams } from '@baukit/navigation';

import { apiFetch } from './api';

export function InvitationPanel({ own }: { readonly own: string | null }): ReactElement | null {
  const held = useHeldParams('/');
  const code = own ?? held?.['invite'];
  const [answer, setAnswer] = useState('');
  if (code === undefined) return null;
  const accept = async (): Promise<void> => {
    const { ok } = await apiFetch('/invitations/redeem', { method: 'POST', body: code });
    setAnswer(ok ? 'Invitation accepted' : 'Invitation refused');
  };
  return (
    <section>
      <p>{`Invitation ${code}`}</p>
      <button type="button" onClick={() => void accept()}>
        Accept invitation
      </button>
      <p role="status">{answer}</p>
    </section>
  );
}
