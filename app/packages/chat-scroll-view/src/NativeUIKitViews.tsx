import React, { forwardRef, useCallback, useImperativeHandle, useMemo, useRef } from "react";
import { Platform, View, type NativeSyntheticEvent, type StyleProp, type ViewStyle } from "react-native";
import { requireNativeView } from "expo-modules-core";

// --- Stage 2: NativeSidebarListView ---

export interface NativeSidebarContextAction {
  id: string;
  title: string;
  systemImage?: string;
  destructive?: boolean;
}

export interface NativeSidebarItem {
  id: string;
  title: string;
  subtitle?: string;
  statusBadge?: string;
  statusColor?: string;
  pinned?: boolean;
  unread?: boolean;
  actions?: NativeSidebarContextAction[];
}

export interface NativeSidebarSection {
  id: string;
  title?: string;
  items: NativeSidebarItem[];
}

export interface NativeSidebarListViewProps {
  sections: NativeSidebarSection[];
  selectedId?: string | null;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onSelectItem?: (itemId: string) => void;
  onSwipeAction?: (itemId: string, action: string) => void;
  onContextAction?: (itemId: string, actionId: string) => void;
}

interface RawNativeSidebarProps {
  sectionsJson: string;
  selectedId?: string | null;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onSelectItem?: (e: NativeSyntheticEvent<{ itemId: string }>) => void;
  onSwipeAction?: (e: NativeSyntheticEvent<{ itemId: string; action: string }>) => void;
  onContextAction?: (e: NativeSyntheticEvent<{ itemId: string; actionId: string }>) => void;
}

// --- Stage 3: NativeComposerInputView ---

export interface NativeComposerInputHandle {
  focus: () => void;
  blur: () => void;
  clear: (keepFocus?: boolean) => void;
}

export interface NativeComposerInputViewProps {
  text: string;
  placeholder?: string;
  editable?: boolean;
  minHeight?: number;
  maxHeight?: number;
  blurOnSubmit?: boolean;
  textColor?: string;
  placeholderColor?: string;
  fontSize?: number;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onChangeText?: (text: string) => void;
  onContentHeightChange?: (height: number) => void;
  onSubmitEditing?: (text: string) => void;
  onPasteImages?: (uris: string[]) => void;
  onFocusChange?: (focused: boolean) => void;
}

interface RawNativeComposerProps {
  text: string;
  placeholder?: string;
  editable?: boolean;
  minHeight?: number;
  maxHeight?: number;
  blurOnSubmit?: boolean;
  textColor?: string;
  placeholderColor?: string;
  fontSize?: number;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onChangeText?: (e: NativeSyntheticEvent<{ text: string }>) => void;
  onContentHeightChange?: (e: NativeSyntheticEvent<{ height: number }>) => void;
  onSubmitEditing?: (e: NativeSyntheticEvent<{ text: string }>) => void;
  onPasteImages?: (e: NativeSyntheticEvent<{ uris: string[] }>) => void;
  onFocusChange?: (e: NativeSyntheticEvent<{ focused: boolean }>) => void;
}

interface RawNativeComposerRef {
  focus?: () => Promise<void> | void;
  blur?: () => Promise<void> | void;
  clear?: (keepFocus: boolean) => Promise<void> | void;
}

// --- Stage 4: NativeSheetView & NativeContextMenuView ---

export type NativeSheetDetent = "medium" | "large";

export interface NativeSheetViewProps {
  open: boolean;
  detents?: NativeSheetDetent[];
  prefersGrabberVisible?: boolean;
  title?: string;
  onDismiss?: () => void;
  children?: React.ReactNode;
}

interface RawNativeSheetProps {
  open: boolean;
  detents?: string[];
  prefersGrabberVisible?: boolean;
  title?: string;
  onDismiss?: (e: NativeSyntheticEvent<Record<string, never>>) => void;
  children?: React.ReactNode;
}

export interface NativeContextMenuAction {
  id: string;
  title: string;
  subtitle?: string;
  systemImage?: string;
  destructive?: boolean;
  disabled?: boolean;
  selected?: boolean;
}

export interface NativeContextMenuViewProps {
  actions: NativeContextMenuAction[];
  menuTitle?: string;
  disabled?: boolean;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onSelectAction: (actionId: string) => void;
  children?: React.ReactNode;
}

interface RawNativeContextMenuProps {
  actionsJson: string;
  menuTitle?: string;
  disabled?: boolean;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onSelectAction?: (e: NativeSyntheticEvent<{ actionId: string }>) => void;
  children?: React.ReactNode;
}

function tryRequireIosView<P>(viewName: string): React.ComponentType<P> | null {
  if (Platform.OS !== "ios") return null;
  try {
    return requireNativeView<P>("NativeUIKit", viewName);
  } catch {
    return null;
  }
}

let cachedSidebar: React.ComponentType<RawNativeSidebarProps> | null | undefined;
let cachedComposer: React.ComponentType<RawNativeComposerProps & { ref?: React.Ref<RawNativeComposerRef> }> | null | undefined;
let cachedSheet: React.ComponentType<RawNativeSheetProps> | null | undefined;
let cachedContextMenu: React.ComponentType<RawNativeContextMenuProps> | null | undefined;

export function isNativeUIKitSupported(): boolean {
  if (Platform.OS !== "ios") return false;
  if (cachedSidebar === undefined) cachedSidebar = tryRequireIosView("NativeSidebarListView");
  return cachedSidebar !== null;
}

export function NativeSidebarListView({
  sections,
  selectedId,
  style,
  testID,
  onSelectItem,
  onSwipeAction,
  onContextAction,
}: NativeSidebarListViewProps): React.ReactElement | null {
  if (cachedSidebar === undefined) cachedSidebar = tryRequireIosView("NativeSidebarListView");
  const NativeView = cachedSidebar;
  const sectionsJson = useMemo(() => JSON.stringify(sections), [sections]);
  const handleSelect = useCallback(
    (e: NativeSyntheticEvent<{ itemId: string }>) => onSelectItem?.(e.nativeEvent.itemId),
    [onSelectItem],
  );
  const handleSwipe = useCallback(
    (e: NativeSyntheticEvent<{ itemId: string; action: string }>) =>
      onSwipeAction?.(e.nativeEvent.itemId, e.nativeEvent.action),
    [onSwipeAction],
  );
  const handleContext = useCallback(
    (e: NativeSyntheticEvent<{ itemId: string; actionId: string }>) =>
      onContextAction?.(e.nativeEvent.itemId, e.nativeEvent.actionId),
    [onContextAction],
  );
  if (!NativeView) return null;
  return (
    <NativeView
      sectionsJson={sectionsJson}
      selectedId={selectedId}
      style={style}
      testID={testID}
      onSelectItem={handleSelect}
      onSwipeAction={handleSwipe}
      onContextAction={handleContext}
    />
  );
}

export const NativeComposerInputView = forwardRef<NativeComposerInputHandle, NativeComposerInputViewProps>(
  function NativeComposerInputView(
    {
      text,
      placeholder,
      editable = true,
      minHeight = 36,
      maxHeight = 160,
      blurOnSubmit = false,
      textColor,
      placeholderColor,
      fontSize = 16,
      style,
      testID,
      onChangeText,
      onContentHeightChange,
      onSubmitEditing,
      onPasteImages,
      onFocusChange,
    },
    ref,
  ) {
    if (cachedComposer === undefined) cachedComposer = tryRequireIosView("NativeComposerInputView");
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
      }),
      [],
    );

    const handleChangeText = useCallback(
      (e: NativeSyntheticEvent<{ text: string }>) => onChangeText?.(e.nativeEvent.text),
      [onChangeText],
    );
    const handleHeight = useCallback(
      (e: NativeSyntheticEvent<{ height: number }>) => onContentHeightChange?.(e.nativeEvent.height),
      [onContentHeightChange],
    );
    const handleSubmit = useCallback(
      (e: NativeSyntheticEvent<{ text: string }>) => onSubmitEditing?.(e.nativeEvent.text),
      [onSubmitEditing],
    );
    const handlePaste = useCallback(
      (e: NativeSyntheticEvent<{ uris: string[] }>) => onPasteImages?.(e.nativeEvent.uris),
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
        text={text}
        placeholder={placeholder}
        editable={editable}
        minHeight={minHeight}
        maxHeight={maxHeight}
        blurOnSubmit={blurOnSubmit}
        textColor={textColor}
        placeholderColor={placeholderColor}
        fontSize={fontSize}
        style={style}
        testID={testID}
        onChangeText={handleChangeText}
        onContentHeightChange={handleHeight}
        onSubmitEditing={handleSubmit}
        onPasteImages={handlePaste}
        onFocusChange={handleFocus}
      />
    );
  },
);

export function NativeSheetView({
  open,
  detents = ["medium", "large"],
  prefersGrabberVisible = true,
  title,
  onDismiss,
  children,
}: NativeSheetViewProps): React.ReactElement | null {
  if (cachedSheet === undefined) cachedSheet = tryRequireIosView("NativeSheetView");
  const NativeView = cachedSheet;
  const handleDismiss = useCallback(() => onDismiss?.(), [onDismiss]);
  if (!NativeView) return null;
  return (
    <NativeView
      open={open}
      detents={detents}
      prefersGrabberVisible={prefersGrabberVisible}
      title={title}
      onDismiss={handleDismiss}
    >
      {children}
    </NativeView>
  );
}

export function NativeContextMenuView({
  actions,
  menuTitle,
  disabled = false,
  style,
  testID,
  onSelectAction,
  children,
}: NativeContextMenuViewProps): React.ReactElement {
  if (cachedContextMenu === undefined) cachedContextMenu = tryRequireIosView("NativeContextMenuView");
  const NativeView = cachedContextMenu;
  const actionsJson = useMemo(() => JSON.stringify(actions), [actions]);
  const handleSelect = useCallback(
    (e: NativeSyntheticEvent<{ actionId: string }>) => onSelectAction(e.nativeEvent.actionId),
    [onSelectAction],
  );
  if (!NativeView) {
    return (
      <View style={style} testID={testID}>
        {children}
      </View>
    );
  }
  return (
    <NativeView
      actionsJson={actionsJson}
      menuTitle={menuTitle}
      disabled={disabled}
      style={style}
      testID={testID}
      onSelectAction={handleSelect}
    >
      {children}
    </NativeView>
  );
}
