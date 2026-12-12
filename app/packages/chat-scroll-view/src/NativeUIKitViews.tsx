import React, { forwardRef, useCallback, useImperativeHandle, useRef } from "react";
import { Platform, type NativeSyntheticEvent, type StyleProp, type ViewStyle } from "react-native";
import { requireNativeViewManager } from "expo-modules-core";

export interface NativeComposerPastedFile {
  fileName: string;
  fileSize: number;
  type: string;
  uri: string;
}

export interface NativeComposerInputHandle {
  focus: () => void;
  blur: () => void;
  clear: (keepFocus?: boolean) => void;
  replaceText: (text: string, selection?: { start: number; end: number }) => void;
  setSelection: (start: number, end: number) => void;
}

export interface NativeComposerInputViewProps {
  initialText: string;
  placeholder?: string;
  editable?: boolean;
  fullscreen?: boolean;
  minHeight?: number;
  maxHeight?: number;
  paddingRight?: number;
  blurOnSubmit?: boolean;
  textColor?: string;
  placeholderColor?: string;
  fontSize?: number;
  monospace?: boolean;
  accessibilityLabel?: string;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onChangeText?: (text: string) => void;
  onContentHeightChange?: (payload: { height: number; lineCount: number }) => void;
  onSelectionChange?: (selection: { start: number; end: number }) => void;
  onSubmitEditing?: (text: string) => void;
  onPasteImages?: (files: NativeComposerPastedFile[]) => void;
  onFocusChange?: (focused: boolean) => void;
}

interface RawNativeComposerProps {
  initialText: string;
  placeholder?: string;
  editable?: boolean;
  fullscreen?: boolean;
  minHeight?: number;
  maxHeight?: number;
  paddingRight?: number;
  blurOnSubmit?: boolean;
  textColor?: string;
  placeholderColor?: string;
  fontSize?: number;
  monospace?: boolean;
  accessibilityLabelText?: string;
  inputTestId?: string;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onChangeText?: (e: NativeSyntheticEvent<{ text: string }>) => void;
  onContentHeightChange?: (e: NativeSyntheticEvent<{ height: number; lineCount: number }>) => void;
  onSelectionChange?: (e: NativeSyntheticEvent<{ start: number; end: number }>) => void;
  onSubmitEditing?: (e: NativeSyntheticEvent<{ text: string }>) => void;
  onPasteImages?: (e: NativeSyntheticEvent<{ files: NativeComposerPastedFile[] }>) => void;
  onFocusChange?: (e: NativeSyntheticEvent<{ focused: boolean }>) => void;
}

interface RawNativeComposerRef {
  focus?: () => Promise<void> | void;
  blur?: () => Promise<void> | void;
  clear?: (keepFocus: boolean) => Promise<void> | void;
  replaceText?: (text: string, selectionStart: number | null, selectionEnd: number | null) => Promise<void> | void;
  setSelection?: (start: number, end: number) => Promise<void> | void;
}

function tryRequireIosView<P>(moduleName: string): React.ComponentType<P> | null {
  if (Platform.OS !== "ios") return null;
  try {
    return requireNativeViewManager<P>(moduleName);
  } catch {
    return null;
  }
}

let cachedComposer:
  | React.ComponentType<RawNativeComposerProps & { ref?: React.Ref<RawNativeComposerRef> }>
  | null
  | undefined;

export function isNativeComposerInputSupported(): boolean {
  if (Platform.OS !== "ios") return false;
  if (cachedComposer === undefined) cachedComposer = tryRequireIosView("NativeComposerInput");
  return cachedComposer !== null;
}

export const NativeComposerInputView = forwardRef<NativeComposerInputHandle, NativeComposerInputViewProps>(
  function NativeComposerInputView(
    {
      initialText,
      placeholder,
      editable = true,
      fullscreen = false,
      minHeight = 30,
      maxHeight = 160,
      paddingRight = 0,
      blurOnSubmit = false,
      textColor,
      placeholderColor,
      fontSize = 16,
      monospace = false,
      accessibilityLabel,
      style,
      testID,
      onChangeText,
      onContentHeightChange,
      onSelectionChange,
      onSubmitEditing,
      onPasteImages,
      onFocusChange,
    },
    ref,
  ) {
    if (cachedComposer === undefined) cachedComposer = tryRequireIosView("NativeComposerInput");
    const NativeView = cachedComposer;
    const innerRef = useRef<RawNativeComposerRef | null>(null);

    useImperativeHandle(
      ref,
      () => ({
        focus() {
          void innerRef.current?.focus?.();
        },
        blur() {
          void innerRef.current?.blur?.();
        },
        clear(keepFocus = true) {
          void innerRef.current?.clear?.(keepFocus);
        },
        replaceText(text: string, selection?: { start: number; end: number }) {
          void innerRef.current?.replaceText?.(text, selection?.start ?? null, selection?.end ?? null);
        },
        setSelection(start: number, end: number) {
          void innerRef.current?.setSelection?.(start, end);
        },
      }),
      [],
    );

    const handleChangeText = useCallback(
      (e: NativeSyntheticEvent<{ text: string }>) => onChangeText?.(e.nativeEvent.text),
      [onChangeText],
    );
    const handleHeight = useCallback(
      (e: NativeSyntheticEvent<{ height: number; lineCount: number }>) =>
        onContentHeightChange?.({ height: e.nativeEvent.height, lineCount: e.nativeEvent.lineCount }),
      [onContentHeightChange],
    );
    const handleSelection = useCallback(
      (e: NativeSyntheticEvent<{ start: number; end: number }>) =>
        onSelectionChange?.({ start: e.nativeEvent.start, end: e.nativeEvent.end }),
      [onSelectionChange],
    );
    const handleSubmit = useCallback(
      (e: NativeSyntheticEvent<{ text: string }>) => onSubmitEditing?.(e.nativeEvent.text),
      [onSubmitEditing],
    );
    const handlePaste = useCallback(
      (e: NativeSyntheticEvent<{ files: NativeComposerPastedFile[] }>) => onPasteImages?.(e.nativeEvent.files),
      [onPasteImages],
    );
    const handleFocus = useCallback(
      (e: NativeSyntheticEvent<{ focused: boolean }>) => onFocusChange?.(e.nativeEvent.focused),
      [onFocusChange],
    );

    if (!NativeView) return null;
    return (
      <NativeView
        ref={innerRef}
        initialText={initialText}
        placeholder={placeholder}
        editable={editable}
        fullscreen={fullscreen}
        minHeight={minHeight}
        maxHeight={maxHeight}
        paddingRight={paddingRight}
        blurOnSubmit={blurOnSubmit}
        textColor={textColor}
        placeholderColor={placeholderColor}
        fontSize={fontSize}
        monospace={monospace}
        accessibilityLabelText={accessibilityLabel}
        inputTestId={testID}
        style={style}
        testID={testID}
        onChangeText={handleChangeText}
        onContentHeightChange={handleHeight}
        onSelectionChange={handleSelection}
        onSubmitEditing={handleSubmit}
        onPasteImages={handlePaste}
        onFocusChange={handleFocus}
      />
    );
  },
);
