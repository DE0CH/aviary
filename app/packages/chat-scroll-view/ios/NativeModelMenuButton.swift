import ExpoModulesCore
import UIKit

private struct NativeThinkingLevelItem: Decodable {
  let id: String
  let label: String
  let selected: Bool
  let enabled: Bool
}

private struct NativeModelMenuItem: Decodable {
  let id: String
  let label: String
  let authSource: String
  let selected: Bool
  let email: String?
  let requiresConfirm: Bool
  let confirmTitle: String?
  let confirmMessage: String?
  let confirmButtonLabel: String?
  let cancelButtonLabel: String?
}

private struct NativeModelMenuSection: Decodable {
  let harness: String
  let title: String
  let items: [NativeModelMenuItem]
}

private struct NativeModelMenuConfig: Decodable {
  let thinkingTitle: String?
  let thinkingLevels: [NativeThinkingLevelItem]
  let sections: [NativeModelMenuSection]
}

/// Native iOS UIButton with `showsMenuAsPrimaryAction = true` hosting an Option B STRICT `UIMenu`
/// model & thinking-level selector. Overlays its React Native trigger pill children so tapping
/// presents the native UIKit menu without resigning first responder (keyboard stays open).
public final class NativeModelMenuButton: ExpoView {
  let onSelectModel = EventDispatcher()
  let onSelectThinkingLevel = EventDispatcher()

  private let menuButton = UIButton(type: .custom)
  private var lastConfigJson: String = ""

  private static let cachedPersonalBadgeImage: UIImage? = {
    let text = "Personal" as NSString
    let font = UIFont.systemFont(ofSize: 10.5, weight: .semibold)
    let textColor = UIColor(red: 147.0 / 255.0, green: 197.0 / 255.0, blue: 253.0 / 255.0, alpha: 1.0) // #93c5fd
    let bgColor = UIColor(red: 96.0 / 255.0, green: 165.0 / 255.0, blue: 250.0 / 255.0, alpha: 0.18)   // rgba(96,165,250,0.18)
    let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: textColor]
    let textSize = text.size(withAttributes: attrs)
    let padX: CGFloat = 6.0
    let padY: CGFloat = 2.5
    let size = CGSize(width: ceil(textSize.width + padX * 2), height: ceil(textSize.height + padY * 2))
    let format = UIGraphicsImageRendererFormat()
    format.opaque = false
    format.scale = UIScreen.main.scale
    let renderer = UIGraphicsImageRenderer(size: size, format: format)
    let img = renderer.image { ctx in
      let rect = CGRect(origin: .zero, size: size)
      let path = UIBezierPath(roundedRect: rect, cornerRadius: size.height / 2.0)
      bgColor.setFill()
      path.fill()
      let textRect = CGRect(
        x: (size.width - textSize.width) / 2.0,
        y: (size.height - textSize.height) / 2.0,
        width: textSize.width,
        height: textSize.height
      )
      text.draw(in: textRect, withAttributes: attrs)
    }
    return img.withRenderingMode(.alwaysOriginal)
  }()

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear
    menuButton.backgroundColor = .clear
    menuButton.showsMenuAsPrimaryAction = true
    menuButton.adjustsImageWhenHighlighted = false
    menuButton.isAccessibilityElement = true
    menuButton.accessibilityTraits = .button
    addSubview(menuButton)
  }

  public override func layoutSubviews() {
    super.layoutSubviews()
    menuButton.frame = bounds
    bringSubviewToFront(menuButton)
  }

  public override func didAddSubview(_ subview: UIView) {
    super.didAddSubview(subview)
    if subview !== menuButton {
      subview.isUserInteractionEnabled = false
      bringSubviewToFront(menuButton)
    }
  }

  func setAccessibilityLabelText(_ label: String?) {
    menuButton.accessibilityLabel = label
  }

  func setButtonTestId(_ testId: String?) {
    menuButton.accessibilityIdentifier = testId
  }

  func setDisabled(_ disabled: Bool) {
    menuButton.isEnabled = !disabled
  }

  func setMenuConfigJson(_ raw: String) {
    guard raw != lastConfigJson else { return }
    lastConfigJson = raw
    guard let data = raw.data(using: .utf8),
          let config = try? JSONDecoder().decode(NativeModelMenuConfig.self, from: data) else {
      menuButton.menu = nil
      return
    }
    menuButton.menu = buildMenu(from: config)
  }

  private func buildMenu(from config: NativeModelMenuConfig) -> UIMenu {
    var topChildren: [UIMenuElement] = []

    // 1. Top thinking palette (iOS 17+ .displayAsPalette + .small; graceful fallback on iOS 15-16).
    if !config.thinkingLevels.isEmpty {
      let levelActions: [UIAction] = config.thinkingLevels.map { lvl in
        var attributes: UIMenuElement.Attributes = []
        if !lvl.enabled {
          attributes.insert(.disabled)
        }
        return UIAction(
          title: lvl.label,
          image: nil,
          identifier: UIAction.Identifier("thinking.\(lvl.id)"),
          attributes: attributes,
          state: lvl.selected ? .on : .off
        ) { [weak self] _ in
          guard let self, lvl.enabled else { return }
          self.onSelectThinkingLevel(["level": lvl.id])
        }
      }
      if #available(iOS 17.0, *) {
        let palette = UIMenu(
          title: "",
          options: [.displayInline, .displayAsPalette],
          preferredElementSize: .small,
          children: levelActions
        )
        topChildren.append(palette)
      } else if #available(iOS 16.0, *) {
        let inlineMenu = UIMenu(
          title: config.thinkingTitle ?? "",
          options: [.displayInline],
          preferredElementSize: .small,
          children: levelActions
        )
        topChildren.append(inlineMenu)
      } else {
        let inlineMenu = UIMenu(
          title: config.thinkingTitle ?? "",
          options: [.displayInline],
          children: levelActions
        )
        topChildren.append(inlineMenu)
      }
    }

    // 2. Harness-grouped model sections (Option B STRICT).
    // Default org API models have ZERO "API"/"Org API" badge or subtitle.
    // Personal BYOA models carry ONLY the connected email subtitle + subtle blue Personal badge.
    for section in config.sections {
      let actions: [UIAction] = section.items.map { item in
        let isPersonal = item.authSource == "personal"
        let action = UIAction(
          title: item.label,
          subtitle: isPersonal ? item.email : nil,
          image: isPersonal ? Self.cachedPersonalBadgeImage : nil,
          identifier: UIAction.Identifier("model.\(section.harness).\(item.authSource).\(item.id)"),
          state: item.selected ? .on : .off
        ) { [weak self] _ in
          self?.handleSelectItem(item)
        }
        return action
      }
      let sectionMenu = UIMenu(
        title: section.title,
        options: [.displayInline],
        children: actions
      )
      topChildren.append(sectionMenu)
    }

    return UIMenu(title: "", children: topChildren)
  }

  private func handleSelectItem(_ item: NativeModelMenuItem) {
    if !item.requiresConfirm {
      onSelectModel([
        "modelId": item.id,
        "authSource": item.authSource,
        "confirmedCrossHarness": false,
      ])
      return
    }
    presentCrossHarnessAlert(for: item)
  }

  private func presentCrossHarnessAlert(for item: NativeModelMenuItem) {
    guard let presenter = nearestViewController() else {
      onSelectModel([
        "modelId": item.id,
        "authSource": item.authSource,
        "confirmedCrossHarness": true,
      ])
      return
    }
    let alert = UIAlertController(
      title: item.confirmTitle ?? "Switch harness?",
      message: item.confirmMessage,
      preferredStyle: .alert
    )
    alert.addAction(
      UIAlertAction(title: item.cancelButtonLabel ?? "Cancel", style: .cancel, handler: nil)
    )
    alert.addAction(
      UIAlertAction(title: item.confirmButtonLabel ?? "Switch on next send", style: .default) { [weak self] _ in
        self?.onSelectModel([
          "modelId": item.id,
          "authSource": item.authSource,
          "confirmedCrossHarness": true,
        ])
      }
    )
    presenter.present(alert, animated: true, completion: nil)
  }

  private func nearestViewController() -> UIViewController? {
    var responder: UIResponder? = self
    while let current = responder {
      if let vc = current as? UIViewController {
        var top = vc
        while let presented = top.presentedViewController {
          top = presented
        }
        return top
      }
      responder = current.next
    }
    return nil
  }
}
