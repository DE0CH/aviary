import React from "react";
import { View } from "react-native";
import type { NativeModelMenuButtonProps } from "./NativeModelMenuButton";

export function isNativeModelMenuSupported(): boolean {
  return false;
}

export function NativeModelMenuButton({ style, testID, children }: NativeModelMenuButtonProps): React.ReactElement {
  return (
    <View style={style} testID={testID}>
      {children}
    </View>
  );
}
