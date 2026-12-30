pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import QtQuick.Effects
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PC

Glass {
    id: panel
    required property Player controller
    readonly property int unit: Kirigami.Units.gridUnit
    readonly property int inset: Kirigami.Units.largeSpacing * 2
    implicitWidth: 20 * unit
    implicitHeight: body.implicitHeight + 2 * inset
    Layout.minimumWidth: 16 * unit
    Layout.preferredWidth: implicitWidth
    Layout.minimumHeight: implicitHeight
    Layout.preferredHeight: implicitHeight
    radius: unit * 0.9

    function time(us) {
        const s = Math.floor(us / 1000000)
        return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0")
    }

    component Orb: PC.ToolButton {
        id: button
        property bool primary: false
        display: PC.ToolButton.IconOnly
        Accessible.name: text
        focusPolicy: Qt.StrongFocus
        PC.ToolTip.text: text
        PC.ToolTip.visible: hovered || visualFocus
        Keys.onReturnPressed: click()
        implicitWidth: panel.unit * (primary ? 2.9 : 2.2)
        implicitHeight: implicitWidth
        icon.width: primary ? Kirigami.Units.iconSizes.medium : Kirigami.Units.iconSizes.smallMedium
        icon.height: primary ? Kirigami.Units.iconSizes.medium : Kirigami.Units.iconSizes.smallMedium
        scale: down ? 0.94 : 1
        Behavior on scale { NumberAnimation { duration: Kirigami.Units.shortDuration } }
        background: Glass {
            radius: width / 2
            tint: button.primary ? Kirigami.Theme.textColor : Kirigami.Theme.backgroundColor
            lit: button.primary || button.hovered || button.down
            border.width: button.visualFocus ? 2 : 1
            border.color: button.visualFocus ? Kirigami.Theme.focusColor : Qt.alpha(Kirigami.Theme.textColor, 0.13)
        }
    }

    ColumnLayout {
        id: body
        anchors.centerIn: parent
        width: parent.width - 2 * panel.inset
        spacing: Kirigami.Units.largeSpacing
        RowLayout {
            spacing: Kirigami.Units.largeSpacing
            Item {
                Layout.preferredWidth: 4 * panel.unit
                Layout.preferredHeight: 4 * panel.unit
                Kirigami.Icon {
                    anchors.fill: parent
                    visible: art.status !== Image.Ready
                    source: "io.github.cloudwave"
                    fallback: "multimedia-player"
                }
                Rectangle {
                    id: mask
                    anchors.fill: parent
                    radius: panel.unit * 0.65
                    visible: false
                    layer.enabled: true
                }
                Image {
                    id: art
                    anchors.fill: parent
                    source: panel.controller.cover.startsWith("https://") ? panel.controller.cover : ""
                    sourceSize: Qt.size(256, 256)
                    asynchronous: true
                    fillMode: Image.PreserveAspectCrop
                    layer.enabled: status === Image.Ready
                    layer.effect: MultiEffect { maskEnabled: true; maskSource: mask }
                }
            }
            ColumnLayout {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                PC.Label {
                    Layout.fillWidth: true
                    text: panel.controller.title || "CloudWave"
                    font.weight: Font.DemiBold
                    font.pixelSize: Kirigami.Theme.defaultFont.pixelSize * 1.15
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    wrapMode: Text.Wrap
                    maximumLineCount: 2
                }
                PC.Label {
                    Layout.fillWidth: true
                    text: panel.controller.artist || panel.controller.message
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    opacity: 0.78
                }
            }
            Orb {
                visible: panel.controller.online
                text: "Открыть CloudWave"
                contentItem: PC.Label {
                    text: "↗"
                    horizontalAlignment: Text.AlignHCenter
                    verticalAlignment: Text.AlignVCenter
                    font.pixelSize: panel.unit
                }
                onClicked: panel.controller.open()
            }
        }
        RowLayout {
            visible: !!panel.controller.track && panel.controller.props.Position !== undefined
            Layout.fillWidth: true
            PC.Label { text: panel.time(progress.pressed ? progress.position * panel.controller.duration : panel.controller.position) }
            PC.Slider {
                id: progress
                Layout.fillWidth: true
                Layout.minimumWidth: panel.unit * 2
                Accessible.name: "Позиция в треке"
                enabled: panel.controller.seekable
                visible: panel.controller.duration > 0
                background: Rectangle {
                    x: progress.leftPadding
                    y: (progress.height - height) / 2
                    width: progress.availableWidth
                    height: 5
                    radius: height / 2
                    color: Qt.alpha(Kirigami.Theme.textColor, 0.16)
                    Rectangle {
                        width: parent.width * progress.position
                        height: parent.height
                        radius: parent.radius
                        color: Kirigami.Theme.textColor
                    }
                }
                handle: Rectangle {
                    width: progress.hovered || progress.pressed || progress.visualFocus ? 14 : 10
                    height: width
                    radius: width / 2
                    x: progress.leftPadding + (progress.availableWidth - width) * progress.position
                    y: (progress.height - height) / 2
                    color: Kirigami.Theme.textColor
                    border.width: progress.visualFocus ? 2 : 0
                    border.color: Kirigami.Theme.focusColor
                    visible: progress.enabled
                }
                implicitHeight: Kirigami.Units.gridUnit * 1.25
                Binding on value {
                    when: !progress.pressed
                    value: panel.controller.position / Math.max(1, panel.controller.duration)
                    restoreMode: Binding.RestoreNone
                }
                property string dragTrack
                onPressedChanged: {
                    if (pressed) dragTrack = panel.controller.track
                    else panel.controller.seek(dragTrack, value * panel.controller.duration)
                }
                onMoved: if (!pressed) panel.controller.seek(panel.controller.track, value * panel.controller.duration)
            }
            PC.Label {
                visible: panel.controller.duration > 0
                text: panel.time(panel.controller.duration)
            }
        }
        RowLayout {
            visible: panel.controller.online
            Layout.alignment: Qt.AlignHCenter
            spacing: 1.35 * panel.unit
            Orb {
                text: "Предыдущий"
                icon.name: "media-skip-backward"
                enabled: panel.controller.available && !!panel.controller.props.CanGoPrevious
                onClicked: panel.controller.command("Previous")
            }
            Orb {
                primary: true
                text: panel.controller.playing ? "Пауза" : "Воспроизвести"
                icon.name: panel.controller.playing ? "media-playback-pause" : "media-playback-start"
                enabled: panel.controller.available && !!(panel.controller.playing ? panel.controller.props.CanPause : panel.controller.props.CanPlay)
                onClicked: panel.controller.command("PlayPause")
            }
            Orb {
                text: "Следующий"
                icon.name: "media-skip-forward"
                enabled: panel.controller.available && !!panel.controller.props.CanGoNext
                onClicked: panel.controller.command("Next")
            }
        }
        PC.Button {
            visible: !panel.controller.online
            Layout.fillWidth: true
            text: "Запустить CloudWave"
            icon.name: "media-playback-start"
            onClicked: panel.controller.open()
        }
    }
}
