// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { createElement, type ReactNode } from 'react';
import { afterEach, expect, it, vi } from 'vitest';

const announceForAccessibility = vi.hoisted(() => vi.fn<(message: string) => void>());

vi.mock('react-native', () => {
  interface ElementProps {
    readonly accessibilityRole?: string;
    readonly children?: ReactNode;
    readonly onPress?: () => void;
  }
  const element = ({ accessibilityRole, children, onPress }: ElementProps) =>
    createElement('div', { role: accessibilityRole, onClick: onPress }, children);
  return {
    AccessibilityInfo: { announceForAccessibility },
    Pressable: element,
    StyleSheet: { create: (styles: unknown) => styles },
    Text: element,
    View: element,
  };
});

import { AppErrorBoundary } from './index.js';

const copy = { title: 'It broke', detail: 'Try again.', retry: 'Retry' };
const colors = { background: '#fff', text: '#000', accent: '#00f', onAccent: '#fff' };

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('reports a throwing screen, shows the fallback and renders again on retry', () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const captureError = vi.fn(() => Promise.resolve());
  let broken = true;
  const Screen = () => {
    if (broken) throw new Error('render failed');
    return <p>content</p>;
  };

  render(
    <AppErrorBoundary telemetry={{ captureError }} copy={copy} colors={colors}>
      <Screen />
    </AppErrorBoundary>,
  );

  expect(captureError).toHaveBeenCalledOnce();
  expect(screen.getByRole('alert').textContent).toContain('Try again.');
  expect(announceForAccessibility).toHaveBeenCalledWith('It broke');

  broken = false;
  fireEvent.click(screen.getByRole('button'));
  expect(screen.getByText('content')).toBeTruthy();
});
