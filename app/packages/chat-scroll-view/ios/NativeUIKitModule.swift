import ExpoModulesCore
import UIKit

/// Invisible native UITextView composer input for iOS: image paste, clamped intrinsic height,
/// line-count reporting, and in-place keep-keyboard-open Send clear.
public final class NativeComposerInputModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeComposerInput")

    View(NativeComposerInputView.self) {
      Events(
        "onChangeText",
        "onContentHeightChange",
        "onSelectionChange",
        "onSubmitEditing",
        "onPasteImages",
        "onFocusChange"
      )

      Prop("initialText") { (view: NativeComposerInputView, value: String) in
        view.setInitialText(value)
      }

      Prop("placeholder") { (view: NativeComposerInputView, value: String?) in
        view.setPlaceholder(value)
      }

      Prop("editable") { (view: NativeComposerInputView, value: Bool) in
        view.setEditable(value)
      }

      Prop("fullscreen") { (view: NativeComposerInputView, value: Bool) in
        view.setFullscreen(value)
      }

      Prop("minHeight") { (view: NativeComposerInputView, value: Double) in
        view.setMinHeight(CGFloat(value))
      }

      Prop("maxHeight") { (view: NativeComposerInputView, value: Double) in
        view.setMaxHeight(CGFloat(value))
      }

      Prop("paddingRight") { (view: NativeComposerInputView, value: Double) in
        view.setPaddingRight(CGFloat(value))
      }

      Prop("blurOnSubmit") { (view: NativeComposerInputView, value: Bool) in
        view.setBlurOnSubmit(value)
      }

      Prop("textColor") { (view: NativeComposerInputView, value: String?) in
        view.setTextColorCss(value)
      }

      Prop("placeholderColor") { (view: NativeComposerInputView, value: String?) in
        view.setPlaceholderColorCss(value)
      }

      Prop("fontSize") { (view: NativeComposerInputView, value: Double) in
        view.setFontSize(CGFloat(value))
      }

      Prop("monospace") { (view: NativeComposerInputView, value: Bool) in
        view.setMonospace(value)
      }

      Prop("accessibilityLabelText") { (view: NativeComposerInputView, value: String?) in
        view.setAccessibilityLabelText(value)
      }

      Prop("inputTestId") { (view: NativeComposerInputView, value: String?) in
        view.setInputTestId(value)
      }

      AsyncFunction("focus") { (view: NativeComposerInputView) in
        MainActor.assumeIsolated {
          view.focusInput()
        }
      }

      AsyncFunction("blur") { (view: NativeComposerInputView) in
        MainActor.assumeIsolated {
          view.blurInput()
        }
      }

      AsyncFunction("clear") { (view: NativeComposerInputView, keepFocus: Bool) in
        MainActor.assumeIsolated {
          view.clearInput(keepFocus: keepFocus)
        }
      }

      AsyncFunction("replaceText") { (view: NativeComposerInputView, text: String, selectionStart: Int?, selectionEnd: Int?) in
        MainActor.assumeIsolated {
          view.replaceText(text, selectionStart: selectionStart, selectionEnd: selectionEnd)
        }
      }

      AsyncFunction("setSelection") { (view: NativeComposerInputView, start: Int, end: Int) in
        MainActor.assumeIsolated {
          view.setSelection(start: start, end: end)
        }
      }
    }
  }
}
