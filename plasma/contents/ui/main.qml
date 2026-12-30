pragma ComponentBehavior: Bound

import QtQuick
import org.kde.plasma.plasmoid

PlasmoidItem {
    id: root
    preferredRepresentation: compactRepresentation
    toolTipTextFormat: Text.PlainText
    toolTipMainText: player.title || "CloudWave"
    toolTipSubText: player.artist || player.message
    Player {
        id: player
        monitorPosition: root.expanded
    }

    compactRepresentation: PanelButton {
        orientation: Plasmoid.formFactor
        checked: root.expanded
        onClicked: root.expanded = !root.expanded
    }

    fullRepresentation: Controls { controller: player }
}
