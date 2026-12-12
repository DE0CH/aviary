import ExpoModulesCore
import UIKit

/// Stage 1: Native UIButton + UIMenu model & thinking-level selector (Option B STRICT)
public final class NativeModelMenuButtonModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeModelMenuButton")

    View(NativeModelMenuButton.self) {
      Events("onSelectModel", "onSelectThinkingLevel")

      Prop("menuConfigJson") { (view: NativeModelMenuButton, value: String) in
        view.setMenuConfigJson(value)
      }

      Prop("accessibilityLabelText") { (view: NativeModelMenuButton, value: String?) in
        view.setAccessibilityLabelText(value)
      }

      Prop("buttonTestId") { (view: NativeModelMenuButton, value: String?) in
        view.setButtonTestId(value)
      }

      Prop("disabled") { (view: NativeModelMenuButton, value: Bool) in
        view.setDisabled(value)
      }
    }
  }
}

/// Stage 2: Native UICollectionView + DiffableDataSource sidebar conversation list
public final class NativeSidebarListModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeSidebarList")

    View(NativeSidebarListView.self) {
      Events("onSelectItem", "onSwipeAction", "onContextAction")

      Prop("sectionsJson") { (view: NativeSidebarListView, value: String) in
        view.setSectionsJson(value)
      }

      Prop("selectedId") { (view: NativeSidebarListView, value: String?) in
        view.setSelectedId(value)
      }
    }
  }
}

/// Stage 3: Native UITextView composer input with image paste, clamped auto-height, and keep-keyboard-open Send
public final class NativeComposerInputModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeComposerInput")

    View(NativeComposerInputView.self) {
      Events("onChangeText", "onContentHeightChange", "onSubmitEditing", "onPasteImages", "onFocusChange")

      Prop("text") { (view: NativeComposerInputView, value: String) in
        view.setText(value)
      }

      Prop("placeholder") { (view: NativeComposerInputView, value: String?) in
        view.setPlaceholder(value)
      }

      Prop("editable") { (view: NativeComposerInputView, value: Bool) in
        view.setEditable(value)
      }

      Prop("minHeight") { (view: NativeComposerInputView, value: Double) in
        view.setMinHeight(CGFloat(value))
      }

      Prop("maxHeight") { (view: NativeComposerInputView, value: Double) in
        view.setMaxHeight(CGFloat(value))
      }

      Prop("blurOnSubmit") { (view: NativeComposerInputView, value: Bool) in
        view.setBlurOnSubmit(value)
      }

      Prop("textColor") { (view: NativeComposerInputView, value: String?) in
        view.setTextColorHex(value)
      }

      Prop("placeholderColor") { (view: NativeComposerInputView, value: String?) in
        view.setPlaceholderColorHex(value)
      }

      Prop("fontSize") { (view: NativeComposerInputView, value: Double) in
        view.setFontSize(CGFloat(value))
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
    }
  }
}

/// Stage 4: Native UISheetPresentationController host
public final class NativeSheetModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeSheet")

    View(NativeSheetView.self) {
      Events("onDismiss")

      Prop("open") { (view: NativeSheetView, value: Bool) in
        view.setOpen(value)
      }

      Prop("detents") { (view: NativeSheetView, value: [String]) in
        view.setDetents(value)
      }

      Prop("prefersGrabberVisible") { (view: NativeSheetView, value: Bool) in
        view.setPrefersGrabberVisible(value)
      }

      Prop("title") { (view: NativeSheetView, value: String?) in
        view.setSheetTitle(value)
      }
    }
  }
}

/// Stage 4: Native UIContextMenuInteraction wrapper
public final class NativeContextMenuModule: Module {
  public func definition() -> ModuleDefinition {
    Name("NativeContextMenu")

    View(NativeContextMenuView.self) {
      Events("onSelectAction")

      Prop("actionsJson") { (view: NativeContextMenuView, value: String) in
        view.setActionsJson(value)
      }

      Prop("menuTitle") { (view: NativeContextMenuView, value: String?) in
        view.setMenuTitle(value)
      }

      Prop("disabled") { (view: NativeContextMenuView, value: Bool) in
        view.setDisabled(value)
      }
    }
  }
}
