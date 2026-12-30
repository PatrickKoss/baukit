import type { ReactElement, RefObject } from 'react';
import {
  usablePermissions,
  type AgentGrant,
  type GrantForm,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { AskFirstFields } from './ask-first-fields';
import { PermissionFields } from './form-fields';
import { LimitFields } from './limit-fields';
import { ObjectFields } from './object-fields';
import type { FormErrors } from './use-form-errors';

type Access = Pick<
  GrantForm,
  'permissions' | 'objects' | 'askFirst' | 'writeLimitPerDay' | 'spendLimitPerDay'
>;

/** What a token or grant may do, with which objects and how often. */
export function AccessFields({
  known,
  credential,
  form,
  onChange,
  errors: { errorOf, isRefused, limitInputs, searchInput },
  permissionsError,
  firstPermission,
}: {
  readonly known: readonly Permission[];
  /** The grant that the form changes. */
  readonly credential?: AgentGrant;
  readonly form: Access;
  readonly onChange: (patch: Partial<Access>) => void;
  readonly errors: FormErrors;
  readonly permissionsError: string;
  readonly firstPermission?: RefObject<HTMLInputElement | null>;
}): ReactElement {
  const saved = { ...form, permissions: usablePermissions(known, form) };
  const isPermissionMissing = saved.permissions.length === 0 || isRefused('permissions');
  return (
    <>
      <PermissionFields
        error={isPermissionMissing ? errorOf('permissions', permissionsError) : undefined}
        {...(firstPermission === undefined ? {} : { firstRef: firstPermission })}
        held={credential?.permissions ?? []}
        known={known}
        onChange={(permissions) => {
          onChange({ permissions });
        }}
        objects={form.objects}
        selected={form.permissions}
      />
      <ObjectFields
        form={form}
        invalid={errorOf('resources', '') !== undefined}
        known={known}
        onChange={(objects) => {
          onChange({ objects });
        }}
        refused={isRefused('resources')}
        searchRef={searchInput}
      />
      <AskFirstFields
        {...(credential === undefined ? {} : { credential })}
        form={form}
        known={known}
        onChange={(askFirst) => {
          onChange({ askFirst });
        }}
      />
      <LimitFields
        {...(credential === undefined ? {} : { credential })}
        errorOf={errorOf}
        form={saved}
        inputRefs={limitInputs}
        known={known}
        onChange={onChange}
      />
    </>
  );
}
