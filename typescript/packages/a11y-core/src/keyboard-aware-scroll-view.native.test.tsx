import { fireEvent, render, screen } from '@testing-library/react-native';
import { createRef } from 'react';
import { FlatList, Keyboard, Text, type ScrollViewProps } from 'react-native';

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
