import React, { forwardRef, useImperativeHandle } from "react";
import { View } from "react-native";
import type {
  NativeComposerInputHandle,
  NativeComposerInputViewProps,
  NativeContextMenuViewProps,
  NativeSheetViewProps,
  NativeSidebarListViewProps,
} from "./NativeUIKitViews";

export function isNativeUIKitSupported(): boolean {
  return false;
}

export function NativeSidebarListView(_props: NativeSidebarListViewProps): React.ReactElement | null {
  return null;
}

export const NativeComposerInputView = forwardRef<NativeComposerInputHandle, NativeComposerInputViewProps>(
  function NativeComposerInputViewWeb(_props, ref) {
    useImperativeHandle(ref, () => ({ focus() {}, blur() {}, clear() {} }), []);
    return null;
  },
);

export function NativeSheetView(_props: NativeSheetViewProps): React.ReactElement | null {
  return null;
}

export function NativeContextMenuView({ style, testID, children }: NativeContextMenuViewProps): React.ReactElement {
  return (
    <View style={style} testID={testID}>
      {children}
    </View>
  );
}
