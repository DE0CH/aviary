import React, { useCallback, useMemo } from "react";
import { Platform, View, type NativeSyntheticEvent, type StyleProp, type ViewStyle } from "react-native";
import { requireNativeView } from "expo-modules-core";

export interface NativeModelMenuThinkingLevel {
  id: string;
  label: string;
  selected: boolean;
  enabled: boolean;
}

export interface NativeModelMenuItemConfig {
  id: string;
  label: string;
  authSource: "org" | "personal";
  selected: boolean;
  email?: string;
  requiresConfirm: boolean;
  confirmTitle?: string;
  confirmMessage?: string;
  confirmButtonLabel?: string;
  cancelButtonLabel?: string;
}

export interface NativeModelMenuSectionConfig {
  harness: string;
  title: string;
  items: NativeModelMenuItemConfig[];
}

export interface NativeModelMenuConfig {
  thinkingTitle?: string;
  thinkingLevels: NativeModelMenuThinkingLevel[];
  sections: NativeModelMenuSectionConfig[];
}

export interface NativeModelMenuSelectPayload {
  modelId: string;
  authSource: "org" | "personal";
  confirmedCrossHarness: boolean;
}

export interface NativeModelMenuButtonProps {
  config: NativeModelMenuConfig;
  accessibilityLabel?: string;
  testID?: string;
  disabled?: boolean;
  style?: StyleProp<ViewStyle>;
  onSelectModel: (payload: NativeModelMenuSelectPayload) => void;
  onSelectThinkingLevel: (level: string) => void;
  children?: React.ReactNode;
}

interface RawNativeModelMenuButtonProps {
  menuConfigJson: string;
  accessibilityLabelText?: string;
  buttonTestId?: string;
  disabled?: boolean;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  onSelectModel?: (event: NativeSyntheticEvent<NativeModelMenuSelectPayload>) => void;
  onSelectThinkingLevel?: (event: NativeSyntheticEvent<{ level: string }>) => void;
  children?: React.ReactNode;
}

let cachedNativeView: React.ComponentType<RawNativeModelMenuButtonProps> | null = null;

function getNativeView(): React.ComponentType<RawNativeModelMenuButtonProps> | null {
  if (Platform.OS !== "ios") return null;
  if (cachedNativeView) return cachedNativeView;
  try {
    cachedNativeView = requireNativeView<RawNativeModelMenuButtonProps>("NativeUIKit", "NativeModelMenuButton");
    return cachedNativeView;
  } catch {
    return null;
  }
}

export function isNativeModelMenuSupported(): boolean {
  return getNativeView() !== null;
}

export function NativeModelMenuButton({
  config,
  accessibilityLabel,
  testID,
  disabled = false,
  style,
  onSelectModel,
  onSelectThinkingLevel,
  children,
}: NativeModelMenuButtonProps): React.ReactElement {
  const NativeView = getNativeView();
  const menuConfigJson = useMemo(() => JSON.stringify(config), [config]);

  const handleSelectModel = useCallback(
    (event: NativeSyntheticEvent<NativeModelMenuSelectPayload>) => {
      onSelectModel(event.nativeEvent);
    },
    [onSelectModel],
  );

  const handleSelectThinkingLevel = useCallback(
    (event: NativeSyntheticEvent<{ level: string }>) => {
      onSelectThinkingLevel(event.nativeEvent.level);
    },
    [onSelectThinkingLevel],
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
      menuConfigJson={menuConfigJson}
      accessibilityLabelText={accessibilityLabel}
      buttonTestId={testID}
      disabled={disabled}
      style={style}
      testID={testID}
      onSelectModel={handleSelectModel}
      onSelectThinkingLevel={handleSelectThinkingLevel}
    >
      {children}
    </NativeView>
  );
}
