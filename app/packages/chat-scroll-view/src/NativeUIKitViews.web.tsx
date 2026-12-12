import React, { forwardRef, useImperativeHandle } from "react";
import type { NativeComposerInputHandle, NativeComposerInputViewProps } from "./NativeUIKitViews";

export function isNativeComposerInputSupported(): boolean {
  return false;
}

export const NativeComposerInputView = forwardRef<NativeComposerInputHandle, NativeComposerInputViewProps>(
  function NativeComposerInputViewWeb(_props, ref) {
    useImperativeHandle(
      ref,
      () => ({
        focus() {},
        blur() {},
        clear() {},
        replaceText() {},
        setSelection() {},
      }),
      [],
    );
    return null;
  },
);
