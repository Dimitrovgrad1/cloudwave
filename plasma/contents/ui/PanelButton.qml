pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.components as PC

PC.ToolButton {
    required property int orientation
    Layout.fillWidth: orientation === PlasmaCore.Types.Vertical
    Layout.fillHeight: orientation === PlasmaCore.Types.Horizontal
    Layout.minimumWidth: Kirigami.Units.iconSizes.small
    Layout.minimumHeight: Kirigami.Units.iconSizes.small
    Layout.preferredWidth: orientation === PlasmaCore.Types.Horizontal ? height : Kirigami.Units.iconSizes.medium
    Layout.preferredHeight: orientation === PlasmaCore.Types.Vertical ? width : Kirigami.Units.iconSizes.medium
    padding: 2
    Accessible.name: "CloudWave"
    focusPolicy: Qt.StrongFocus
    contentItem: Kirigami.Icon {
        source: "io.github.cloudwave"
        fallback: "multimedia-player"
    }
    Keys.onReturnPressed: click()
}
