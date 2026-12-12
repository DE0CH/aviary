import ExpoModulesCore
import UIKit

private struct NativeContextActionItem: Decodable {
  let id: String
  let title: String
  let subtitle: String?
  let systemImage: String?
  let destructive: Bool?
  let disabled: Bool?
  let selected: Bool?
}

/// Stage 4: Native `UIContextMenuInteraction` wrapper for long-press / context menus on iOS
/// with real system preview lift, haptics, and native `UIMenu` rendering.
public final class NativeContextMenuView: ExpoView, UIContextMenuInteractionDelegate {
  let onSelectAction = EventDispatcher()

  private var actions: [NativeContextActionItem] = []
  private var menuTitle: String = ""
  private var isDisabled = false
  private var lastActionsJson: String = ""

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear
    let interaction = UIContextMenuInteraction(delegate: self)
    addInteraction(interaction)
  }

  func setActionsJson(_ raw: String) {
    guard raw != lastActionsJson else { return }
    lastActionsJson = raw
    guard let data = raw.data(using: .utf8),
          let decoded = try? JSONDecoder().decode([NativeContextActionItem].self, from: data) else {
      actions = []
      return
    }
    actions = decoded
  }

  func setMenuTitle(_ title: String?) {
    menuTitle = title ?? ""
  }

  func setDisabled(_ disabled: Bool) {
    isDisabled = disabled
  }

  public func contextMenuInteraction(
    _ interaction: UIContextMenuInteraction,
    configurationForMenuAtLocation location: CGPoint
  ) -> UIContextMenuConfiguration? {
    guard !isDisabled, !actions.isEmpty else { return nil }
    let snapshot = actions
    let title = menuTitle
    return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { [weak self] _ in
      let children: [UIAction] = snapshot.map { item in
        var attrs: UIMenuElement.Attributes = []
        if item.destructive == true { attrs.insert(.destructive) }
        if item.disabled == true { attrs.insert(.disabled) }
        return UIAction(
          title: item.title,
          subtitle: item.subtitle,
          image: item.systemImage.flatMap { UIImage(systemName: $0) },
          identifier: UIAction.Identifier("ctx.\(item.id)"),
          attributes: attrs,
          state: (item.selected ?? false) ? .on : .off
        ) { [weak self] _ in
          self?.onSelectAction(["actionId": item.id])
        }
      }
      return UIMenu(title: title, children: children)
    }
  }
}
