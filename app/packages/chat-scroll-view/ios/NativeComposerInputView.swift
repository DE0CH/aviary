import ExpoModulesCore
import UIKit

private final class ComposerTextView: UITextView {
  var onPasteImagesCallback: (([String]) -> Void)?

  override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
    if action == #selector(paste(_:)), UIPasteboard.general.hasImages {
      return true
    }
    return super.canPerformAction(action, withSender: sender)
  }

  override func paste(_ sender: Any?) {
    if UIPasteboard.general.hasImages, let images = UIPasteboard.general.images, !images.isEmpty {
      var uris: [String] = []
      let tmpDir = FileManager.default.temporaryDirectory
      for img in images {
        guard let data = img.pngData() else { continue }
        let fileUrl = tmpDir.appendingPathComponent("paste-\(UUID().uuidString).png")
        if (try? data.write(to: fileUrl)) != nil {
          uris.append(fileUrl.absoluteString)
        }
      }
      if !uris.isEmpty {
        onPasteImagesCallback?(uris)
        // If pasteboard also carries text alongside the image, do not double-paste raw URLs.
        return
      }
    }
    super.paste(sender)
  }
}

/// Stage 3: Native Swift `UITextView` composer input owning text storage, image paste,
/// clamped intrinsic height growth, and smooth keep-keyboard-open Send clear.
public final class NativeComposerInputView: ExpoView, UITextViewDelegate {
  let onChangeText = EventDispatcher()
  let onContentHeightChange = EventDispatcher()
  let onSubmitEditing = EventDispatcher()
  let onPasteImages = EventDispatcher()
  let onFocusChange = EventDispatcher()

  private let textView = ComposerTextView()
  private let placeholderLabel = UILabel()
  private var minHeight: CGFloat = 36
  private var maxHeight: CGFloat = 160
  private var blurOnSubmit: Bool = false
  private var lastReportedHeight: CGFloat = 0
  private var suppressTextEvent = false

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear

    textView.delegate = self
    textView.backgroundColor = .clear
    textView.font = UIFont.systemFont(ofSize: 16)
    textView.textColor = .label
    textView.isScrollEnabled = false
    textView.textContainerInset = UIEdgeInsets(top: 8, left: 4, bottom: 8, right: 4)
    textView.textContainer.lineFragmentPadding = 0
    textView.returnKeyType = .default
    textView.onPasteImagesCallback = { [weak self] uris in
      self?.onPasteImages(["uris": uris])
    }

    placeholderLabel.font = textView.font
    placeholderLabel.textColor = .placeholderText
    placeholderLabel.numberOfLines = 1
    placeholderLabel.isUserInteractionEnabled = false

    addSubview(textView)
    addSubview(placeholderLabel)
  }

  public override func layoutSubviews() {
    super.layoutSubviews()
    textView.frame = bounds
    let inset = textView.textContainerInset
    placeholderLabel.frame = CGRect(
      x: inset.left + 2,
      y: inset.top,
      width: max(0, bounds.width - inset.left - inset.right - 4),
      height: max(20, (textView.font?.lineHeight ?? 20) + 2)
    )
    recomputeHeightIfNeeded(animated: false)
  }

  func setText(_ value: String) {
    if textView.text == value { return }
    suppressTextEvent = true
    textView.text = value
    suppressTextEvent = false
    placeholderLabel.isHidden = !value.isEmpty
    recomputeHeightIfNeeded(animated: false)
  }

  func setPlaceholder(_ value: String?) {
    placeholderLabel.text = value
    placeholderLabel.isHidden = !(textView.text ?? "").isEmpty
  }

  func setEditable(_ editable: Bool) {
    textView.isEditable = editable
  }

  func setMinHeight(_ value: CGFloat) {
    minHeight = max(24, value)
    recomputeHeightIfNeeded(animated: false)
  }

  func setMaxHeight(_ value: CGFloat) {
    maxHeight = max(minHeight, value)
    recomputeHeightIfNeeded(animated: false)
  }

  func setBlurOnSubmit(_ value: Bool) {
    blurOnSubmit = value
  }

  func setTextColorHex(_ hex: String?) {
    if let color = hex.flatMap(UIColor.fromHex) {
      textView.textColor = color
    }
  }

  func setPlaceholderColorHex(_ hex: String?) {
    if let color = hex.flatMap(UIColor.fromHex) {
      placeholderLabel.textColor = color
    }
  }

  func setFontSize(_ size: CGFloat) {
    let font = UIFont.systemFont(ofSize: max(11, size))
    textView.font = font
    placeholderLabel.font = font
    recomputeHeightIfNeeded(animated: false)
  }

  func focusInput() {
    textView.becomeFirstResponder()
  }

  func blurInput() {
    textView.resignFirstResponder()
  }

  func clearInput(keepFocus: Bool) {
    suppressTextEvent = true
    textView.text = ""
    suppressTextEvent = false
    placeholderLabel.isHidden = false
    if !keepFocus {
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

  private func recomputeHeightIfNeeded(animated: Bool) {
    let targetWidth = bounds.width > 0 ? bounds.width : UIScreen.main.bounds.width - 32
    let fitted = textView.sizeThatFits(CGSize(width: targetWidth, height: .greatestFiniteMagnitude)).height
    let clamped = min(maxHeight, max(minHeight, ceil(fitted)))
    let shouldScroll = fitted > maxHeight + 1
    if textView.isScrollEnabled != shouldScroll {
      textView.isScrollEnabled = shouldScroll
    }
    if abs(clamped - lastReportedHeight) > 0.5 {
      lastReportedHeight = clamped
      if animated {
        UIView.animate(withDuration: 0.18, delay: 0, options: [.curveEaseOut, .beginFromCurrentState]) {
          self.layoutIfNeeded()
        }
      }
      onContentHeightChange(["height": Double(clamped)])
    }
  }
}

private extension UIColor {
  static func fromHex(_ raw: String) -> UIColor? {
    let cleaned = raw.trimmingCharacters(in: .whitespacesAndNewlines).replacingOccurrences(of: "#", with: "")
    guard cleaned.count == 6 || cleaned.count == 8, let val = UInt64(cleaned, radix: 16) else { return nil }
    if cleaned.count == 6 {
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
}
