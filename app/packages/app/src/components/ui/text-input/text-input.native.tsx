import React, {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useReducer,
  useState,
} from "react";
import { Platform, StyleSheet, TextInput, type TextStyle } from "react-native";
import { BottomSheetTextInput } from "@gorhom/bottom-sheet";
import PasteInput, {
  type PastedFile,
  type PasteTextInputInstance,
} from "@mattermost/react-native-paste-input";
import {
  isNativeComposerInputSupported,
  NativeComposerInputView,
  type NativeComposerInputHandle,
  type NativeComposerPastedFile,
} from "@getpaseo/chat-scroll-view";
import { useIsInsideBottomSheet } from "@/components/ui/bottom-sheet-scope";
import type { EditingTextInputHandle, EditingTextInputProps } from "./types";

type NativeInput = (TextInput | PasteTextInputInstance) & {
  blur(): void;
  focus(): void;
  isFocused?(): boolean;
  clear?(): void;
  replaceText?(text: string, selection?: { start: number; end: number }): void;
  setNativeProps?(props: { text?: string; selection?: { start: number; end: number } }): void;
  setSelection?(start: number, end: number): void;
  getNativeRef?(): unknown;
};

function isMonospaceFamily(fontFamily: string | undefined): boolean {
  if (!fontFamily) return false;
  const lower = fontFamily.toLowerCase();
  return lower.includes("mono") || lower.includes("menlo") || lower.includes("courier");
}

function toNumeric(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

export const EditingTextInput = forwardRef<EditingTextInputHandle, EditingTextInputProps>(
  function EditingTextInputNative(allProps, ref) {
    const isInsideBottomSheet = useIsInsideBottomSheet();
    const {
      initialValue = "",
      onChangeText,
      onPasteImages,
      onPasteError,
      variant = isInsideBottomSheet ? "bottom-sheet" : "default",
      fullscreen = false,
      onLineCountChange,
      value: _,
      defaultValue: __,
      ...props
    } = allProps as EditingTextInputProps & { value?: unknown; defaultValue?: unknown };

    const useNativeIosComposer =
      Platform.OS === "ios" &&
      Boolean(props.multiline) &&
      variant !== "bottom-sheet" &&
      isNativeComposerInputSupported();

    const inputRef = useRef<NativeInput | null>(null);
    const nativeComposerRef = useRef<NativeComposerInputHandle | null>(null);
    const initialTextRef = useRef(initialValue);
    const textRef = useRef(initialTextRef.current);
    const focusedRef = useRef(false);
    // Resetting the editor swaps the native input on Android to reset intrinsic multiline
    // sizing. On iOS we clear in-place so the focused UITextView never unmounts and the
    // keyboard never dismisses and re-opens.
    const isAwaitingReplacementRef = useRef(false);
    const [replacement, setReplacement] = useState({ revision: 0, autoFocus: false });
    // Fabric re-measures the Android input when its `text` prop changes. Only bump on Android.
    const [, bumpTextRevision] = useReducer((revision: number) => revision + 1, 0);

    const flatStyle = useMemo<TextStyle>(
      () => (StyleSheet.flatten(props.style) as TextStyle | undefined) ?? {},
      [props.style],
    );
    const minHeight = toNumeric(flatStyle.minHeight, 30);
    const maxHeight = toNumeric(flatStyle.maxHeight, 160);
    const paddingRight = toNumeric(flatStyle.paddingRight, 0);
    const fontSize = toNumeric(flatStyle.fontSize, 16);
    const textColor = typeof flatStyle.color === "string" ? flatStyle.color : undefined;
    const placeholderColor =
      typeof props.placeholderTextColor === "string" ? props.placeholderTextColor : undefined;
    const monospace = isMonospaceFamily(flatStyle.fontFamily);

    const [nativeHeight, setNativeHeight] = useState(minHeight);

    useEffect(() => {
      if (!useNativeIosComposer) return;
      if (props.autoFocus) {
        focusedRef.current = true;
        nativeComposerRef.current?.focus();
      }
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, []);

    const assignInputRef = useCallback((input: NativeInput | null) => {
      inputRef.current = input;
      if (input) isAwaitingReplacementRef.current = false;
    }, []);

    const setReplacementFocus = useCallback((autoFocus: boolean) => {
      setReplacement((current) => ({ ...current, autoFocus }));
    }, []);

    useImperativeHandle(
      ref,
      () => ({
        focus: () => {
          if (useNativeIosComposer) {
            focusedRef.current = true;
            nativeComposerRef.current?.focus();
            return;
          }
          if (isAwaitingReplacementRef.current) {
            setReplacementFocus(true);
            return;
          }
          inputRef.current?.focus();
        },
        blur: () => {
          if (useNativeIosComposer) {
            focusedRef.current = false;
            nativeComposerRef.current?.blur();
            return;
          }
          if (isAwaitingReplacementRef.current) {
            setReplacementFocus(false);
            return;
          }
          inputRef.current?.blur();
        },
        isFocused: () => {
          if (useNativeIosComposer) return focusedRef.current;
          return inputRef.current?.isFocused?.() ?? false;
        },
        getText: () => textRef.current,
        replaceText: (nextText, selection) => {
          textRef.current = nextText;
          if (useNativeIosComposer) {
            nativeComposerRef.current?.replaceText(nextText, selection);
            return;
          }
          if (inputRef.current?.replaceText) {
            inputRef.current.replaceText(nextText, selection);
            return;
          }
          if (nextText === "") {
            inputRef.current?.clear?.();
            return;
          }
          inputRef.current?.setNativeProps?.({
            text: nextText,
            ...(selection ? { selection } : {}),
          });
          if (selection) inputRef.current?.setSelection?.(selection.start, selection.end);
        },
        setSelection: (selection) => {
          if (useNativeIosComposer) {
            nativeComposerRef.current?.setSelection(selection.start, selection.end);
            return;
          }
          if (inputRef.current?.setSelection) {
            inputRef.current.setSelection(selection.start, selection.end);
            return;
          }
          inputRef.current?.setNativeProps?.({ selection });
        },
        reset: () => {
          textRef.current = "";
          if (useNativeIosComposer) {
            nativeComposerRef.current?.clear(focusedRef.current);
            setNativeHeight(minHeight);
            return;
          }
          const autoFocus = inputRef.current?.isFocused?.() ?? false;
          if (inputRef.current?.replaceText) {
            inputRef.current.replaceText("");
          } else {
            inputRef.current?.clear?.();
          }
          // On iOS, keep the same mounted UITextView so the keyboard never dismisses and re-opens.
          if (Platform.OS === "ios") {
            inputRef.current?.setNativeProps?.({ text: "" });
            return;
          }
          isAwaitingReplacementRef.current = true;
          setReplacement((current) => ({ revision: current.revision + 1, autoFocus }));
        },
        getNativeRef: () => {
          if (useNativeIosComposer) return nativeComposerRef.current;
          return inputRef.current?.getNativeRef?.() ?? inputRef.current;
        },
      }),
      [minHeight, setReplacementFocus, useNativeIosComposer],
    );

    const handleChangeText = useCallback(
      (nextText: string) => {
        textRef.current = nextText;
        onChangeText?.(nextText);
        if (Platform.OS !== "ios") {
          bumpTextRevision();
        }
      },
      [onChangeText],
    );

    const handleNativeContentHeight = useCallback(
      (payload: { height: number; lineCount: number }) => {
        if (!fullscreen) {
          setNativeHeight((current) => (Math.abs(current - payload.height) > 0.5 ? payload.height : current));
        }
        onLineCountChange?.(payload.lineCount);
      },
      [fullscreen, onLineCountChange],
    );

    const onSelectionChangeProp = props.onSelectionChange;
    const handleNativeSelectionChange = useCallback(
      (selection: { start: number; end: number }) => {
        onSelectionChangeProp?.({
          nativeEvent: { selection },
        } as Parameters<NonNullable<typeof onSelectionChangeProp>>[0]);
      },
      [onSelectionChangeProp],
    );

    const onFocusProp = props.onFocus;
    const onBlurProp = props.onBlur;
    const handleNativeFocusChange = useCallback(
      (focused: boolean) => {
        focusedRef.current = focused;
        if (focused) {
          onFocusProp?.({} as Parameters<NonNullable<typeof onFocusProp>>[0]);
        } else {
          onBlurProp?.({} as Parameters<NonNullable<typeof onBlurProp>>[0]);
        }
      },
      [onBlurProp, onFocusProp],
    );

    const handleNativePasteImages = useCallback(
      (files: NativeComposerPastedFile[]) => {
        if (files.length > 0) {
          onPasteImages?.(files);
        }
      },
      [onPasteImages],
    );

    const handlePaste = useCallback(
      (error: string | null | undefined, files: PastedFile[]) => {
        if (error) {
          onPasteError?.(error);
        } else if (files.length > 0) {
          onPasteImages?.(files);
        }
      },
      [onPasteError, onPasteImages],
    );

    const nativeViewStyle = useMemo(
      () =>
        fullscreen
          ? ({ flex: 1, width: "100%", height: "100%" } as const)
          : ({ width: "100%", height: Math.max(minHeight, Math.min(maxHeight, nativeHeight)) } as const),
      [fullscreen, maxHeight, minHeight, nativeHeight],
    );

    if (useNativeIosComposer) {
      return (
        <NativeComposerInputView
          ref={nativeComposerRef}
          initialText={initialTextRef.current}
          placeholder={props.placeholder}
          editable={props.editable ?? true}
          fullscreen={fullscreen}
          minHeight={minHeight}
          maxHeight={maxHeight}
          paddingRight={paddingRight}
          blurOnSubmit={props.blurOnSubmit ?? false}
          textColor={textColor}
          placeholderColor={placeholderColor}
          fontSize={fontSize}
          monospace={monospace}
          accessibilityLabel={props.accessibilityLabel}
          testID={props.testID}
          style={nativeViewStyle}
          onChangeText={handleChangeText}
          onContentHeightChange={handleNativeContentHeight}
          onSelectionChange={handleNativeSelectionChange}
          onPasteImages={handleNativePasteImages}
          onFocusChange={handleNativeFocusChange}
        />
      );
    }

    const autoFocus = replacement.revision === 0 ? props.autoFocus : replacement.autoFocus;

    if (onPasteImages || onPasteError) {
      return (
        <PasteInput
          {...props}
          autoFocus={autoFocus}
          key={replacement.revision}
          ref={assignInputRef as React.Ref<PasteTextInputInstance>}
          defaultValue={textRef.current}
          onChangeText={handleChangeText}
          onPaste={handlePaste}
        />
      );
    }
    if (variant === "bottom-sheet") {
      return (
        <BottomSheetTextInput
          {...props}
          autoFocus={autoFocus}
          key={replacement.revision}
          ref={assignInputRef as unknown as React.Ref<never>}
          defaultValue={textRef.current}
          onChangeText={handleChangeText}
        />
      );
    }
    return (
      <TextInput
        {...props}
        autoFocus={autoFocus}
        key={replacement.revision}
        ref={assignInputRef as React.Ref<TextInput>}
        defaultValue={textRef.current}
        onChangeText={handleChangeText}
      />
    );
  },
);
