import ExpoModulesCore
import UIKit

private final class ComposerTextView: UITextView {
  var onPasteFilesCallback: (([[String: Any]]) -> Void)?

  override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
    if action == #selector(paste(_:)), UIPasteboard.general.hasImages {
      return true
    }
    return super.canPerformAction(action, withSender: sender)
  }

  override func paste(_ sender: Any?) {
    if UIPasteboard.general.hasImages, let images = UIPasteboard.general.images, !images.isEmpty {
      var files: [[String: Any]] = []
      let tmpDir = FileManager.default.temporaryDirectory
      for img in images {
        guard let data = img.pngData() else { continue }
        let fileName = "paste-\(UUID().uuidString).png"
        let fileUrl = tmpDir.appendingPathComponent(fileName)
        if (try? data.write(to: fileUrl)) != nil {
          files.append([
            "fileName": fileName,
            "fileSize": data.count,
            "type": "image/png",
            "uri": fileUrl.absoluteString,
          ])
        }
      }
      if !files.isEmpty {
        onPasteFilesCallback?(files)
        return
      }
    }
    super.paste(sender)
  }
}

/// Invisible native Swift `UITextView` composer input for iOS.
/// Preserves exact JS composer visual styling while owning text storage, image paste,
/// intrinsic min/max height growth, line-count reporting, and in-place keep-keyboard-open Send clear.
public final class NativeComposerInputView: ExpoView, UITextViewDelegate {
  let onChangeText = EventDispatcher()
  let onContentHeightChange = EventDispatcher()
  let onSelectionChange = EventDispatcher()
  let onSubmitEditing = EventDispatcher()
  let onPasteImages = EventDispatcher()
  let onFocusChange = EventDispatcher()

  private let textView = ComposerTextView()
  private let placeholderLabel = UILabel()
  private var didApplyInitialText = false
  private var fullscreen = false
  private var minHeight: CGFloat = 30
  private var maxHeight: CGFloat = 160
  private var rightPadding: CGFloat = 0
  private var fontSizeValue: CGFloat = 16
  private var monospaceFont = false
  private var blurOnSubmit = false
  private var pendingFocus = false
  private var lastReportedHeight: CGFloat = 0
  private var lastReportedLines: Int = 1
  private var suppressTextEvent = false
  private var suppressSelectionEvent = false

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear

    textView.delegate = self
    textView.backgroundColor = .clear
    textView.font = UIFont.systemFont(ofSize: fontSizeValue)
    textView.textColor = .label
    textView.isScrollEnabled = false
    textView.textContainerInset = UIEdgeInsets(top: 5, left: 0, bottom: 5, right: 0)
    textView.textContainer.lineFragmentPadding = 0
    textView.returnKeyType = .default
    textView.keyboardDismissMode = .none
    textView.adjustsFontForContentSizeCategory = false
    textView.onPasteFilesCallback = { [weak self] files in
      self?.onPasteImages(["files": files])
    }

    placeholderLabel.font = textView.font
    placeholderLabel.textColor = .placeholderText
    placeholderLabel.numberOfLines = 1
    placeholderLabel.lineBreakMode = .byTruncatingTail
    placeholderLabel.isUserInteractionEnabled = false

    addSubview(textView)
    addSubview(placeholderLabel)
  }

  public override func didMoveToWindow() {
    super.didMoveToWindow()
    if window != nil && pendingFocus {
      pendingFocus = false
      textView.becomeFirstResponder()
    }
  }

  public override func layoutSubviews() {
    super.layoutSubviews()
    textView.frame = bounds
    let inset = textView.textContainerInset
    let lineH = ceil(textView.font?.lineHeight ?? 20)
    placeholderLabel.frame = CGRect(
      x: inset.left,
      y: inset.top,
      width: max(0, bounds.width - inset.left - inset.right),
      height: max(20, lineH)
    )
    recomputeHeightIfNeeded(animated: false)
  }

  func setInitialText(_ value: String) {
    if didApplyInitialText { return }
    didApplyInitialText = true
    applyText(value, selectionStart: nil, selectionEnd: nil)
  }

  func replaceText(_ value: String, selectionStart: Int?, selectionEnd: Int?) {
    didApplyInitialText = true
    applyText(value, selectionStart: selectionStart, selectionEnd: selectionEnd)
  }

  func setSelection(start: Int, end: Int) {
    let utf16Len = (textView.text as NSString?)?.length ?? 0
    let clampedStart = max(0, min(start, utf16Len))
    let clampedEnd = max(clampedStart, min(end, utf16Len))
    suppressSelectionEvent = true
    textView.selectedRange = NSRange(location: clampedStart, length: clampedEnd - clampedStart)
    suppressSelectionEvent = false
  }

  func setPlaceholder(_ value: String?) {
    placeholderLabel.text = value
    placeholderLabel.isHidden = !(textView.text ?? "").isEmpty
  }

  func setEditable(_ editable: Bool) {
    textView.isEditable = editable
  }

  func setFullscreen(_ value: Bool) {
    if fullscreen == value { return }
    fullscreen = value
    textView.keyboardDismissMode = value ? .interactive : .none
    if value {
      textView.isScrollEnabled = true
    } else {
      recomputeHeightIfNeeded(animated: false)
    }
    setNeedsLayout()
  }

  func setMinHeight(_ value: CGFloat) {
    minHeight = max(20, value)
    recomputeHeightIfNeeded(animated: false)
  }

  func setMaxHeight(_ value: CGFloat) {
    maxHeight = max(minHeight, value)
    recomputeHeightIfNeeded(animated: false)
  }

  func setPaddingRight(_ value: CGFloat) {
    let clamped = max(0, value)
    if abs(rightPadding - clamped) < 0.5 { return }
    rightPadding = clamped
    textView.textContainerInset = UIEdgeInsets(top: 5, left: 0, bottom: 5, right: rightPadding)
    setNeedsLayout()
    recomputeHeightIfNeeded(animated: false)
  }

  func setBlurOnSubmit(_ value: Bool) {
    blurOnSubmit = value
  }

  func setTextColorCss(_ css: String?) {
    if let color = css.flatMap(UIColor.fromCssColor) {
      textView.textColor = color
      textView.tintColor = color
    }
  }

  func setPlaceholderColorCss(_ css: String?) {
    if let color = css.flatMap(UIColor.fromCssColor) {
      placeholderLabel.textColor = color
    }
  }

  func setFontSize(_ size: CGFloat) {
    let clamped = max(11, size)
    if abs(fontSizeValue - clamped) < 0.25 { return }
    fontSizeValue = clamped
    applyFont()
  }

  func setMonospace(_ value: Bool) {
    if monospaceFont == value { return }
    monospaceFont = value
    applyFont()
  }

  func setAccessibilityLabelText(_ value: String?) {
    textView.accessibilityLabel = value
  }

  func setInputTestId(_ value: String?) {
    textView.accessibilityIdentifier = value
  }

  func focusInput() {
    if window == nil {
      pendingFocus = true
      return
    }
    pendingFocus = false
    textView.becomeFirstResponder()
  }

  func blurInput() {
    pendingFocus = false
    textView.resignFirstResponder()
  }

  /// Clear text and shrink height smoothly in-place WITHOUT unmounting or resigning first responder.
  func clearInput(keepFocus: Bool) {
    didApplyInitialText = true
    suppressTextEvent = true
    textView.text = ""
    textView.selectedRange = NSRange(location: 0, length: 0)
    textView.setContentOffset(.zero, animated: false)
    suppressTextEvent = false
    placeholderLabel.isHidden = false
    if !keepFocus {
      pendingFocus = false
      textView.resignFirstResponder()
    }
    recomputeHeightIfNeeded(animated: true)
  }

  public func textViewDidBeginEditing(_ textView: UITextView) {
    onFocusChange(["focused": true])
  }

  public func textViewDidEndEditing(_ textView: UITextView) {
    onFocusChange(["focused": false])
  }

  public func textViewDidChange(_ textView: UITextView) {
    placeholderLabel.isHidden = !(textView.text ?? "").isEmpty
    if !suppressTextEvent {
      onChangeText(["text": textView.text ?? ""])
    }
    recomputeHeightIfNeeded(animated: false)
  }

  public func textViewDidChangeSelection(_ textView: UITextView) {
    if suppressSelectionEvent { return }
    let range = textView.selectedRange
    onSelectionChange([
      "start": range.location,
      "end": range.location + range.length,
    ])
  }

  public func textView(
    _ textView: UITextView,
    shouldChangeTextIn range: NSRange,
    replacementText text: String
  ) -> Bool {
    if text == "\n" && blurOnSubmit {
      onSubmitEditing(["text": textView.text ?? ""])
      return false
    }
    return true
  }

  private func applyFont() {
    let font = monospaceFont
      ? UIFont.monospacedSystemFont(ofSize: fontSizeValue, weight: .regular)
      : UIFont.systemFont(ofSize: fontSizeValue)
    textView.font = font
    placeholderLabel.font = font
    setNeedsLayout()
    recomputeHeightIfNeeded(animated: false)
  }

  private func applyText(_ value: String, selectionStart: Int?, selectionEnd: Int?) {
    if textView.text != value {
      suppressTextEvent = true
      textView.text = value
      suppressTextEvent = false
    }
    placeholderLabel.isHidden = !value.isEmpty
    if let start = selectionStart {
      setSelection(start: start, end: selectionEnd ?? start)
    } else {
      let len = (value as NSString).length
      setSelection(start: len, end: len)
    }
    recomputeHeightIfNeeded(animated: false)
  }

  private func recomputeHeightIfNeeded(animated: Bool) {
    let targetWidth = bounds.width > 0 ? bounds.width : UIScreen.main.bounds.width - 32
    let fitted = textView.sizeThatFits(CGSize(width: targetWidth, height: .greatestFiniteMagnitude)).height
    let lineHeight = max(1, textView.font?.lineHeight ?? 20)
    let insetVertical = textView.textContainerInset.top + textView.textContainerInset.bottom
    let contentHeight = max(0, fitted - insetVertical)
    let lineCount = max(1, Int(round(contentHeight / lineHeight)))

    if fullscreen {
      if !textView.isScrollEnabled {
        textView.isScrollEnabled = true
      }
      if lineCount != lastReportedLines {
        lastReportedLines = lineCount
        onContentHeightChange([
          "height": Double(lastReportedHeight > 0 ? lastReportedHeight : minHeight),
          "lineCount": lineCount,
        ])
      }
      return
    }

    let clamped = min(maxHeight, max(minHeight, ceil(fitted)))
    let shouldScroll = fitted > maxHeight + 1
    if textView.isScrollEnabled != shouldScroll {
      textView.isScrollEnabled = shouldScroll
    }
    if abs(clamped - lastReportedHeight) > 0.5 || lineCount != lastReportedLines {
      lastReportedHeight = clamped
      lastReportedLines = lineCount
      if animated {
        UIView.animate(withDuration: 0.16, delay: 0, options: [.curveEaseOut, .beginFromCurrentState]) {
          self.layoutIfNeeded()
        }
      }
      onContentHeightChange([
        "height": Double(clamped),
        "lineCount": lineCount,
      ])
    }
  }
}

private extension UIColor {
  static func fromCssColor(_ raw: String) -> UIColor? {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.hasPrefix("#") {
      let hex = String(trimmed.dropFirst())
      if hex.count == 3, let val = UInt64(hex, radix: 16) {
        let r = CGFloat((val >> 8) & 0xf) / 15.0
        let g = CGFloat((val >> 4) & 0xf) / 15.0
        let b = CGFloat(val & 0xf) / 15.0
        return UIColor(red: r, green: g, blue: b, alpha: 1.0)
      }
      guard hex.count == 6 || hex.count == 8, let val = UInt64(hex, radix: 16) else { return nil }
      if hex.count == 6 {
        return UIColor(
          red: CGFloat((val >> 16) & 0xff) / 255.0,
          green: CGFloat((val >> 8) & 0xff) / 255.0,
          blue: CGFloat(val & 0xff) / 255.0,
          alpha: 1.0
        )
      }
      return UIColor(
        red: CGFloat((val >> 24) & 0xff) / 255.0,
        green: CGFloat((val >> 16) & 0xff) / 255.0,
        blue: CGFloat((val >> 8) & 0xff) / 255.0,
        alpha: CGFloat(val & 0xff) / 255.0
      )
    }
    let lower = trimmed.lowercased()
    if lower.hasPrefix("rgb(") || lower.hasPrefix("rgba("), lower.hasSuffix(")") {
      let openIdx = lower.index(after: lower.firstIndex(of: "(")!)
      let closeIdx = lower.index(before: lower.endIndex)
      let parts = lower[openIdx..<closeIdx]
        .split(separator: ",")
        .map { $0.trimmingCharacters(in: .whitespaces) }
      guard parts.count == 3 || parts.count == 4,
            let r = Double(parts[0]),
            let g = Double(parts[1]),
            let b = Double(parts[2])
      else { return nil }
      let a = parts.count == 4 ? (Double(parts[3]) ?? 1.0) : 1.0
      return UIColor(
        red: CGFloat(r / 255.0),
        green: CGFloat(g / 255.0),
        blue: CGFloat(b / 255.0),
        alpha: CGFloat(max(0, min(1, a)))
      )
    }
    return nil
  }
}
