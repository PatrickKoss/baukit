import { fireEvent, render, screen } from '@testing-library/react-native';
import { createRef } from 'react';
import { FlatList, Keyboard, Text, TextInput, type ScrollViewProps } from 'react-native';

import { KeyboardAwareScrollView, KeyboardAwareView } from './native.js';

const renderScrollView = (props: ScrollViewProps) => <KeyboardAwareScrollView {...props} />;

test('a FlatList scrolls in it and keeps its ref, its rows and its handlers', async () => {
  jest.spyOn(Keyboard, 'isVisible').mockReturnValue(true);
  const list = createRef<FlatList<string>>();
  const onContentSizeChange = jest.fn();
  await render(
    <KeyboardAwareView>
      <FlatList
        data={['first', 'second']}
        onContentSizeChange={onContentSizeChange}
        ref={list}
        renderItem={({ item }) => <Text>{item}</Text>}
        renderScrollComponent={renderScrollView}
        testID="list"
      />
    </KeyboardAwareView>,
  );

  expect(screen.getByText('second')).toBeOnTheScreen();
  expect(list.current?.getNativeScrollRef()).toBeTruthy();
  const scrollView = () => screen.getByTestId('list');
  expect(scrollView().props['automaticallyAdjustKeyboardInsets']).toBe(true);

  await fireEvent(scrollView(), 'contentSizeChange', 411, 900);
  await fireEvent(scrollView(), 'scrollBeginDrag', { nativeEvent: {} });

  expect(onContentSizeChange).toHaveBeenCalledWith(411, 900);
  expect(scrollView().props['scrollsChildToFocus']).toBe(false);
});

test('the handlers of the app still run', async () => {
  const onContentSizeChange = jest.fn();
  const onFocus = jest.fn();
  const onLayout = jest.fn();
  const onScrollBeginDrag = jest.fn();
  await render(
    <KeyboardAwareView onFocus={onFocus}>
      <KeyboardAwareScrollView
        onContentSizeChange={onContentSizeChange}
        onLayout={onLayout}
        onScrollBeginDrag={onScrollBeginDrag}
        testID="scroll"
      >
        <TextInput testID="field" />
      </KeyboardAwareScrollView>
    </KeyboardAwareView>,
  );
  const drag = { nativeEvent: { contentOffset: { x: 0, y: 40 } } };
  const layout = { nativeEvent: { layout: { x: 0, y: 0, width: 411, height: 900 } } };

  await fireEvent(screen.getByTestId('field'), 'focus');
  await fireEvent(screen.getByTestId('scroll'), 'contentSizeChange', 411, 900);
  await fireEvent(screen.getByTestId('scroll'), 'layout', layout);
  await fireEvent(screen.getByTestId('scroll'), 'scrollBeginDrag', drag);

  expect(onFocus).toHaveBeenCalledTimes(1);
  expect(onContentSizeChange.mock.calls).toEqual([[411, 900]]);
  expect(onLayout.mock.calls).toEqual([[layout]]);
  expect(onScrollBeginDrag.mock.calls).toEqual([[drag]]);
});

test('typing into the focused field ends the stop after a scroll by hand', async () => {
  jest.spyOn(Keyboard, 'isVisible').mockReturnValue(true);
  const input = createRef<TextInput>();
  await render(
    <KeyboardAwareView>
      <KeyboardAwareScrollView testID="scroll">
        <TextInput ref={input} testID="field" />
        <TextInput testID="other" />
      </KeyboardAwareScrollView>
    </KeyboardAwareView>,
  );
  await fireEvent(screen.getByTestId('scroll'), 'scrollBeginDrag', { nativeEvent: {} });
  if (!input.current) throw new Error('the field is not mounted');
  jest.spyOn(TextInput.State, 'currentlyFocusedInput').mockReturnValue(input.current);
  const typed = { target: input.current, nativeEvent: { text: 'a', eventCount: 1 } };

  await fireEvent(screen.getByTestId('other'), 'change', { ...typed, target: {} });
  expect(screen.getByTestId('scroll').props['scrollsChildToFocus']).toBe(false);

  await fireEvent(screen.getByTestId('field'), 'change', typed);
  expect(screen.getByTestId('scroll').props['scrollsChildToFocus']).toBeUndefined();
});
