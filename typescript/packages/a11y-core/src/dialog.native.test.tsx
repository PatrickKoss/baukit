import { act, fireEvent, render, screen } from '@testing-library/react-native';
import {
  Component,
  createRef,
  StrictMode,
  type ComponentRef,
  type PropsWithChildren,
  type ReactElement,
  type ReactNode,
} from 'react';
import { AccessibilityInfo, Modal, Platform, StyleSheet, Text } from 'react-native';

import { Dialog, type DialogProps } from './native.js';

/** The view controllers on the screen, the lowest first, as `RCTModalHostViewComponentView.mm` drives them. */
const mockController = {
  stack: [] as symbol[],
  /** The end of each dismissal that runs. */
  dismissals: [] as (() => void)[],
  listeners: new Set<() => void>(),
  /** iOS presents from the root only. Android puts any window on top. */
  presentsFromRootOnly: true,
  present(id: symbol, parent: symbol | undefined): boolean {
    if (this.presentsFromRootOnly && this.stack.at(-1) !== parent) return false;
    this.stack.push(id);
    return true;
  },
  /** UIKit takes away what the controller presents, and the controller itself only without that. */
  dismiss(id: symbol, onDismiss: () => void): void {
    const index = this.stack.indexOf(id);
    const isTop = index === this.stack.length - 1;
    this.dismissals.push(() => {
      if (index >= 0) this.stack.splice(isTop ? index : index + 1);
      onDismiss();
    });
  },
};

jest.mock('react-native/Libraries/Modal/Modal', () => {
  const react = jest.requireActual<typeof import('react')>('react');
  const Parent = react.createContext<symbol | undefined>(undefined);
  function FakeModal({
    children,
    onDismiss,
    onShow,
    visible = true,
  }: PropsWithChildren<{
    onDismiss?: () => void;
    onShow?: () => void;
    visible?: boolean;
  }>): ReactElement | null {
    const parent = react.useContext(Parent);
    const [id] = react.useState(() => Symbol('modal'));
    const [, update] = react.useState(0);
    const handlers = react.useRef({ onDismiss, onShow, mounted: false });
    react.useEffect(() => {
      handlers.current = { onDismiss, onShow, mounted: true };
    });
    react.useEffect(
      () => () => {
        handlers.current.mounted = false;
      },
      [],
    );
    react.useEffect(() => {
      if (!visible) return undefined;
      if (mockController.present(id, parent)) handlers.current.onShow?.();
      update((count) => count + 1);
      return () => {
        mockController.dismiss(id, () => {
          if (!handlers.current.mounted) return;
          update((count) => count + 1);
          handlers.current.onDismiss?.();
        });
      };
    }, [id, parent, visible]);
    return mockController.stack.includes(id) ? (
      <Parent.Provider value={id}>{children}</Parent.Provider>
    ) : null;
  }
  return { __esModule: true, default: FakeModal };
});

interface MockRef {
  readonly current: { readonly props?: { readonly testID?: string } } | null;
}
/** The test IDs that the screen reader went to. */
const mockPlaces: unknown[] = [];

jest.mock('./native-focus', () => {
  const nativeNodeHandle = (ref?: MockRef) => ref?.current?.props?.testID ?? null;
  return {
    nativeNodeHandle,
    focusAccessibilityElement: (ref?: MockRef) => {
      const place = nativeNodeHandle(ref);
      if (place !== null) mockPlaces.push(place);
      return place !== null;
    },
  };
});

const finishDismissals = async (): Promise<void> => {
  await act(() => {
    for (const finish of mockController.dismissals.splice(0)) finish();
  });
};
const question = () => screen.queryByText('Question');
const form = () => screen.queryByText('Form');

function dialogOf(
  text: string,
  visible: boolean,
  props: Partial<PropsWithChildren<DialogProps>> = {},
): ReactElement {
  const { children, ...rest } = props;
  return (
    <Dialog key={text} label={text} onClose={jest.fn()} testID={text} visible={visible} {...rest}>
      <Text>{text}</Text>
      {children}
    </Dialog>
  );
}

const formAndQuestion = (isFormOpen: boolean, isQuestionOpen: boolean): ReactElement => (
  <>
    {dialogOf('Question', isQuestionOpen)}
    {dialogOf('Form', isFormOpen)}
  </>
);

const formWithQuestion = (isFormOpen: boolean, isQuestionOpen: boolean): ReactElement =>
  dialogOf('Form', isFormOpen, {
    children: dialogOf('Question', isQuestionOpen, { nested: true }),
  });

class Boundary extends Component<PropsWithChildren, { readonly message?: string }> {
  override state: { readonly message?: string } = {};
  static getDerivedStateFromError(error: Error) {
    return { message: error.message };
  }
  override render(): ReactNode {
    return this.state.message === undefined ? (
      this.props.children
    ) : (
      <Text>{this.state.message}</Text>
    );
  }
}

const silenceReact = (): void => {
  jest.spyOn(console, 'error').mockImplementation(() => undefined);
};

afterEach(() => {
  jest.useRealTimers();
  mockController.stack = [];
  mockController.dismissals = [];
  mockController.presentsFromRootOnly = true;
  jest.restoreAllMocks();
});

test('the fake shows both faults of a plain Modal', async () => {
  const beside = (isFormOpen: boolean): ReactElement => (
    <>
      <Modal visible={isFormOpen}>
        <Text>Form</Text>
      </Modal>
      <Modal visible={!isFormOpen}>
        <Text>Question</Text>
      </Modal>
    </>
  );
  const page = await render(beside(true));
  await page.rerender(beside(false));
  await finishDismissals();
  expect(question()).toBeNull();
  await page.unmount();
  mockController.stack = [];

  const inside = (isOpen: boolean): ReactElement => (
    <Modal visible={isOpen}>
      <Text>Form</Text>
      <Modal visible={isOpen}>
        <Text>Question</Text>
      </Modal>
    </Modal>
  );
  const nested = await render(inside(true));
  await nested.rerender(inside(true));
  expect(question()).toBeOnTheScreen();
  await nested.rerender(inside(false));
  await finishDismissals();
  expect(form()).toBeOnTheScreen();
});

test('the next dialog waits until iOS has taken the closing one off the screen', async () => {
  const page = await render(formAndQuestion(true, false));
  expect(form()).toBeOnTheScreen();

  await page.rerender(formAndQuestion(false, true));
  expect(question()).toBeNull();
  await finishDismissals();

  expect(question()).toBeOnTheScreen();
  expect(form()).toBeNull();
});

test('a dialog that opens again waits for its own end', async () => {
  const page = await render(dialogOf('Form', true));
  await page.rerender(dialogOf('Form', false));
  await page.rerender(dialogOf('Form', true));
  await finishDismissals();

  expect(form()).toBeOnTheScreen();
  expect(mockController.stack).toHaveLength(1);
});

test('nobody waits for a dialog that closed before iOS showed it', async () => {
  const isBusy = Symbol('another controller');
  mockController.stack = [isBusy];
  const page = await render(formAndQuestion(true, false));
  mockController.stack = [];

  await page.rerender(formAndQuestion(false, true));

  expect(question()).toBeOnTheScreen();
});

test('a dialog that is removed while it closes keeps nobody waiting', async () => {
  const page = await render(formAndQuestion(true, false));
  await page.rerender(formAndQuestion(false, false));
  await page.rerender(dialogOf('Question', false));
  await finishDismissals();
  await page.rerender(dialogOf('Question', true));

  expect(question()).toBeOnTheScreen();
});

test('Android does not wait, because it has no end to wait for', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  mockController.presentsFromRootOnly = false;
  const page = await render(formAndQuestion(true, false));

  await page.rerender(formAndQuestion(false, true));

  expect(screen.queryByText('Question', { includeHiddenElements: true })).toBeOnTheScreen();
});

test('a nested question is a view that fills the open dialog, and both close together', async () => {
  const page = await render(formWithQuestion(true, false));
  await page.rerender(formWithQuestion(true, true));
  expect(mockController.stack).toHaveLength(1);
  expect(StyleSheet.flatten(screen.getByTestId('Question').props['style'] as object)).toEqual(
    StyleSheet.flatten(StyleSheet.absoluteFill),
  );
  expect(screen.getByTestId('Question')).toHaveProp('accessibilityViewIsModal', true);

  await page.rerender(formWithQuestion(false, false));
  await finishDismissals();

  expect(form()).toBeNull();
  expect(question()).toBeNull();
});

test.each(['ios', 'android'] as const)(
  'a dialog beside one that stays open names the mistake on %s',
  async (os) => {
    jest.replaceProperty(Platform, 'OS', os);
    silenceReact();
    const page = (isQuestionOpen: boolean): ReactElement => (
      <>
        {dialogOf('Form', true)}
        <Boundary>{dialogOf('Question', isQuestionOpen)}</Boundary>
      </>
    );
    const view = await render(page(false));

    await view.rerender(page(true));

    expect(
      screen.getByText(/give the new one `nested`/u, { includeHiddenElements: true }),
    ).toBeOnTheScreen();
    expect(form()).toBeOnTheScreen();
  },
);

test('a dialog that replaces a removed open one names the mistake', async () => {
  silenceReact();
  const page = await render(<Boundary>{dialogOf('Form', true)}</Boundary>);

  await page.rerender(<Boundary>{dialogOf('Question', true)}</Boundary>);

  expect(screen.getByText(/Keep the first one mounted/u)).toBeOnTheScreen();
});

test('a dialog opens after a removed one in a later update', async () => {
  const page = await render(dialogOf('Form', true));
  await page.rerender(<Text>Page</Text>);
  await finishDismissals();

  await page.rerender(dialogOf('Question', true));

  expect(question()).toBeOnTheScreen();
});

test('a test with fake timers opens a dialog after one that its cleanup removed', async () => {
  jest.useFakeTimers();
  const page = await render(dialogOf('Form', true));
  await page.unmount();
  await finishDismissals();

  await render(dialogOf('Question', true));

  expect(question()).toBeOnTheScreen();
});

test('the double effects of StrictMode are no mistake', async () => {
  await render(<StrictMode>{dialogOf('Form', true)}</StrictMode>);
  await finishDismissals();
  expect(screen.queryByText(/Dialog opened/u)).toBeNull();
});

describe('the screen reader', () => {
  const layout = { nativeEvent: { layout: { x: 0, y: 0, width: 390, height: 844 } } };

  beforeEach(() => {
    mockPlaces.length = 0;
    jest.spyOn(AccessibilityInfo, 'setAccessibilityFocus').mockImplementation((place) => {
      mockPlaces.push(place);
    });
  });

  test('moves to the panel when iOS shows the dialog', async () => {
    await render(dialogOf('Form', true));

    expect(mockPlaces).toEqual(['Form']);
    expect(screen.getByTestId('Form')).toHaveProp('role', 'dialog');
    expect(screen.getByLabelText('Form')).toBe(screen.getByTestId('Form'));
  });

  test('starts at the title of a dialog that names one', async () => {
    const titleRef = createRef<ComponentRef<typeof Text>>();
    await render(
      dialogOf('Form', true, {
        titleRef,
        children: (
          <Text ref={titleRef} testID="title">
            Title
          </Text>
        ),
      }),
    );

    expect(mockPlaces).toEqual(['title']);
  });

  test('moves to a nested question once its panel is laid out, and back to the button', async () => {
    const triggerRef = createRef<ComponentRef<typeof Text>>();
    const nested = (isOpen: boolean): ReactElement => (
      <>
        <Text ref={triggerRef} testID="Discard">
          Discard
        </Text>
        {dialogOf('Question', isOpen, { nested: true, triggerRef })}
      </>
    );
    const page = await render(nested(true));
    expect(mockPlaces).toEqual([]);

    await fireEvent(screen.getByTestId('Question'), 'layout', layout);
    await fireEvent(screen.getByTestId('Question'), 'layout', layout);
    expect(mockPlaces).toEqual(['Question']);

    await page.rerender(nested(false));
    expect(mockPlaces).toEqual(['Question', 'Discard']);
  });
});
