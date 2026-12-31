import { useRef, useState, type RefObject } from 'react';
import type { TextInput } from 'react-native';
import type { LimitField, PermissionField } from '@baukit/api-runtime/permissions';

import type { SectionFailure } from './texts';

type InputRef = RefObject<TextInput | null>;

export interface FormErrors {
  readonly limitInputs: Readonly<Record<LimitField, InputRef>>;
  /** The search for objects, to correct a refused choice with. */
  readonly searchInput: InputRef;
  readonly errorOf: (field: PermissionField, text: string) => string | undefined;
  /** Whether the API refused the field in the last request. */
  readonly isRefused: (field: PermissionField) => boolean;
  /** Marks `invalid` and focuses the first of these fields that has an input. */
  readonly mark: (invalid: readonly PermissionField[]) => void;
}

/** The errors of a form: the fields that it refused itself and the ones that the API refused. */
export function useFormErrors(
  failure: SectionFailure | undefined,
  inputs: Readonly<Partial<Record<PermissionField, InputRef>>>,
): FormErrors {
  const [invalid, setInvalid] = useState<readonly PermissionField[]>([]);
  const limitInputs = {
    writeLimitPerDay: useRef<TextInput>(null),
    spendLimitPerDay: useRef<TextInput>(null),
  };
  const searchInput = useRef<TextInput>(null);
  const refused = failure?.code === 'invalid_fields' ? failure.fields : [];
  return {
    limitInputs,
    searchInput,
    errorOf: (field, text) =>
      invalid.includes(field) || refused.includes(field) ? text : undefined,
    isRefused: (field) => refused.includes(field),
    mark: (fields) => {
      setInvalid(fields);
      const all: typeof inputs = { ...inputs, ...limitInputs, resources: searchInput };
      const first = fields.find((field) => all[field] !== undefined);
      if (first !== undefined) all[first]?.current?.focus();
    },
  };
}
