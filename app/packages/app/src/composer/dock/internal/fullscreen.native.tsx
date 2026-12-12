import type { ReactNode } from "react";
import { StyleSheet, View, type ViewProps } from "react-native";

/**
 * The editing region of a composer. Inline it continues the shrink chain;
 * in fullscreen it fills the remaining flex space between the top bar and footer.
 * Keyboard clearance is owned continuously by a single animated paddingBottom on
 * the fullscreen dock container (no split layoutShift vs translateY desync).
 */
export function ComposerFullscreenBody({
  fullscreen,
  children,
}: {
  fullscreen: boolean;
  children: ReactNode;
}) {
  return <View style={fullscreen ? styles.fullscreen : styles.inline}>{children}</View>;
}

/** The bottom toolbar/attachments footer of a fullscreen composer, laid out above the keyboard. */
export function ComposerFullscreenFooter({ children, ...props }: ViewProps) {
  return <View {...props}>{children}</View>;
}

const styles = StyleSheet.create({
  inline: { flexShrink: 1 },
  fullscreen: { flex: 1, minHeight: 0 },
});
