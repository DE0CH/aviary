import ExpoModulesCore
import UIKit

private struct SidebarContextAction: Decodable, Hashable {
  let id: String
  let title: String
  let systemImage: String?
  let destructive: Bool?
}

private struct SidebarItemData: Decodable, Hashable {
  let id: String
  let title: String
  let subtitle: String?
  let statusBadge: String?
  let statusColor: String?
  let pinned: Bool?
  let unread: Bool?
  let actions: [SidebarContextAction]?
}

private struct SidebarSectionData: Decodable, Hashable {
  let id: String
  let title: String?
  let items: [SidebarItemData]
}

/// Stage 2: Native `UICollectionView` backed by `UICollectionViewDiffableDataSource` and a
/// `.sidebar` compositional list layout for zero-jank 120fps scrolling and instant selection.
public final class NativeSidebarListView: ExpoView, UICollectionViewDelegate {
  let onSelectItem = EventDispatcher()
  let onSwipeAction = EventDispatcher()
  let onContextAction = EventDispatcher()

  private var collectionView: UICollectionView!
  private var dataSource: UICollectionViewDiffableDataSource<String, String>!
  private var sectionsById: [String: SidebarSectionData] = [:]
  private var itemsById: [String: SidebarItemData] = [:]
  private var selectedId: String? = nil
  private var lastSectionsJson: String = ""

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear
    setupCollectionView()
  }

  private func setupCollectionView() {
    var listConfig = UICollectionLayoutListConfiguration(appearance: .sidebarPlain)
    listConfig.showsSeparators = false
    listConfig.backgroundColor = .clear
    listConfig.headerMode = .supplementary
    listConfig.trailingSwipeActionsConfigurationProvider = { [weak self] indexPath in
      guard let self, let itemId = self.dataSource.itemIdentifier(for: indexPath),
            let item = self.itemsById[itemId] else { return nil }
      let deleteAction = UIContextualAction(style: .destructive, title: "Delete") { [weak self] _, _, done in
        self?.onSwipeAction(["itemId": item.id, "action": "delete"])
        done(true)
      }
      let pinTitle = (item.pinned ?? false) ? "Unpin" : "Pin"
      let pinAction = UIContextualAction(style: .normal, title: pinTitle) { [weak self] _, _, done in
        self?.onSwipeAction(["itemId": item.id, "action": (item.pinned ?? false) ? "unpin" : "pin"])
        done(true)
      }
      pinAction.backgroundColor = .systemBlue
      return UISwipeActionsConfiguration(actions: [deleteAction, pinAction])
    }

    let layout = UICollectionViewCompositionalLayout.list(using: listConfig)
    collectionView = UICollectionView(frame: bounds, collectionViewLayout: layout)
    collectionView.backgroundColor = .clear
    collectionView.delegate = self
    collectionView.alwaysBounceVertical = true
    collectionView.keyboardDismissMode = .onDrag
    addSubview(collectionView)

    let cellReg = UICollectionView.CellRegistration<UICollectionViewListCell, String> { [weak self] cell, _, itemId in
      guard let self, let item = self.itemsById[itemId] else { return }
      var content = UIListContentConfiguration.subtitleCell()
      content.text = item.title
      content.textProperties.numberOfLines = 1
      content.textProperties.font = UIFont.systemFont(
        ofSize: 14,
        weight: (item.unread ?? false) ? .semibold : .regular
      )
      content.secondaryText = item.subtitle
      content.secondaryTextProperties.numberOfLines = 1
      content.secondaryTextProperties.font = UIFont.systemFont(ofSize: 12, weight: .regular)
      content.secondaryTextProperties.color = .secondaryLabel
      cell.contentConfiguration = content

      var accessories: [UICellAccessory] = []
      if item.pinned == true {
        let pinView = UIImageView(image: UIImage(systemName: "pin.fill"))
        pinView.tintColor = .secondaryLabel
        pinView.contentMode = .scaleAspectFit
        accessories.append(.customView(configuration: .init(customView: pinView, placement: .trailing())))
      }
      if let badge = item.statusBadge, !badge.isEmpty {
        let label = UILabel()
        label.text = badge
        label.font = UIFont.systemFont(ofSize: 11, weight: .medium)
        label.textColor = .secondaryLabel
        label.sizeToFit()
        accessories.append(.customView(configuration: .init(customView: label, placement: .trailing())))
      }
      cell.accessories = accessories

      var bg = UIBackgroundConfiguration.listSidebarCell()
      if self.selectedId == item.id {
        bg.backgroundColor = UIColor.secondarySystemFill
        bg.cornerRadius = 8
      } else {
        bg.backgroundColor = .clear
      }
      cell.backgroundConfiguration = bg
    }

    let headerReg = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(
      elementKind: UICollectionView.elementKindSectionHeader
    ) { [weak self] headerView, _, indexPath in
      guard let self else { return }
      let sectionId = self.dataSource.snapshot().sectionIdentifiers[safe: indexPath.section]
      let title = sectionId.flatMap { self.sectionsById[$0]?.title }
      var content = headerView.defaultContentConfiguration()
      content.text = title
      content.textProperties.font = UIFont.systemFont(ofSize: 11, weight: .semibold)
      content.textProperties.color = .secondaryLabel
      headerView.contentConfiguration = content
    }

    dataSource = UICollectionViewDiffableDataSource<String, String>(collectionView: collectionView) { cv, idx, id in
      cv.dequeueConfiguredReusableCell(using: cellReg, for: idx, item: id)
    }
    dataSource.supplementaryViewProvider = { cv, _, idx in
      cv.dequeueConfiguredReusableSupplementaryView(using: headerReg, for: idx)
    }
  }

  public override func layoutSubviews() {
    super.layoutSubviews()
    collectionView.frame = bounds
  }

  func setSectionsJson(_ raw: String) {
    guard raw != lastSectionsJson else { return }
    lastSectionsJson = raw
    guard let data = raw.data(using: .utf8),
          let sections = try? JSONDecoder().decode([SidebarSectionData].self, from: data) else {
      return
    }
    sectionsById.removeAll(keepingCapacity: true)
    itemsById.removeAll(keepingCapacity: true)

    var snapshot = NSDiffableDataSourceSnapshot<String, String>()
    var seenIds = Set<String>()
    for section in sections {
      sectionsById[section.id] = section
      snapshot.appendSections([section.id])
      var ids: [String] = []
      for item in section.items where seenIds.insert(item.id).inserted {
        itemsById[item.id] = item
        ids.append(item.id)
      }
      snapshot.appendItems(ids, toSection: section.id)
    }
    dataSource.apply(snapshot, animatingDifferences: false)
    if let sel = selectedId, let ip = dataSource.indexPath(for: sel) {
      collectionView.selectItem(at: ip, animated: false, scrollPosition: [])
    }
  }

  func setSelectedId(_ value: String?) {
    let previous = selectedId
    selectedId = value
    var toReconfigure: [String] = []
    if let prev = previous, itemsById[prev] != nil { toReconfigure.append(prev) }
    if let cur = value, cur != previous, itemsById[cur] != nil { toReconfigure.append(cur) }
    if !toReconfigure.isEmpty {
      var snap = dataSource.snapshot()
      snap.reconfigureItems(toReconfigure)
      dataSource.apply(snap, animatingDifferences: false)
    }
  }

  public func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
    guard let itemId = dataSource.itemIdentifier(for: indexPath) else { return }
    setSelectedId(itemId)
    onSelectItem(["itemId": itemId])
  }

  public func collectionView(
    _ collectionView: UICollectionView,
    contextMenuConfigurationForItemAt indexPath: IndexPath,
    point: CGPoint
  ) -> UIContextMenuConfiguration? {
    guard let itemId = dataSource.itemIdentifier(for: indexPath),
          let item = itemsById[itemId],
          let actions = item.actions, !actions.isEmpty else {
      return nil
    }
    return UIContextMenuConfiguration(identifier: itemId as NSString, previewProvider: nil) { [weak self] _ in
      let menuActions = actions.map { act in
        UIAction(
          title: act.title,
          image: act.systemImage.flatMap { UIImage(systemName: $0) },
          attributes: (act.destructive ?? false) ? .destructive : []
        ) { [weak self] _ in
          self?.onContextAction(["itemId": item.id, "actionId": act.id])
        }
      }
      return UIMenu(title: "", children: menuActions)
    }
  }
}

private extension Array {
  subscript(safe index: Int) -> Element? {
    indices.contains(index) ? self[index] : nil
  }
}
