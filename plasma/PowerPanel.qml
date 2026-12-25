pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents3
import org.kde.plasma.extras as PlasmaExtras

Item {
    id: panel

    implicitWidth: 420
    implicitHeight: 490

    required property var dataState
    property bool pinned: false
    signal command(string op, string value)

    readonly property string review: dataState.review || ""
    readonly property string blocked: dataState.blocked || ""
    readonly property string notice: dataState.message || blocked
    readonly property var profiles: dataState.profiles || []
    readonly property var customProfiles: dataState.customProfiles || []
    readonly property bool working: !!dataState.working
    readonly property bool pending: !!dataState.pending
    readonly property bool temporary: !!dataState.temporary
    readonly property bool unlimited: !!dataState.unlimited
    readonly property bool recovery: !!dataState.recovery
    readonly property int remaining: Math.max(0, dataState.seconds || 0)
    readonly property bool canModify: !working && !blocked
    readonly property bool canAdjustFans: canModify && !recovery && (!pending || temporary)
    readonly property bool showFanActions: !review && !recovery && (!pending || temporary)
    readonly property int cpuReading: typeof dataState.cpu === "number" ? dataState.cpu : -1
    readonly property int gpuReading: typeof dataState.gpu === "number" ? dataState.gpu : -1
    readonly property bool hasAdjustableFan: cpuReading >= 0 || gpuReading >= 0
    readonly property bool cpuChanged: cpuReading >= 0 && draft.cpu >= 0 && draft.cpu !== cpuReading
    readonly property bool gpuChanged: gpuReading >= 0 && draft.gpu >= 0 && draft.gpu !== gpuReading
    readonly property int activeFanDuration: temporary && !unlimited ? dataState.fanDuration || 0 : 0
    readonly property int selectedFanDuration: draft.seconds >= 0 ? draft.seconds : activeFanDuration
    readonly property bool durationChanged: temporary && hasAdjustableFan && draft.seconds >= 0
        && draft.seconds !== activeFanDuration
    readonly property bool dirty: cpuChanged || gpuChanged || durationChanged

    QtObject {
        id: draft
        property int cpu: -1
        property int gpu: -1
        property int seconds: -1
    }

    onCpuReadingChanged: draft.cpu = -1
    onGpuReadingChanged: draft.gpu = -1
    onTemporaryChanged: draft.seconds = -1
    onActiveFanDurationChanged: {
        if (draft.seconds === activeFanDuration)
            draft.seconds = -1
    }
    onDirtyChanged: command("edit", dirty ? "1" : "0")
    onReviewChanged: {
        const view = reviewScroll.contentItem as Flickable
        if (view)
            view.contentY = view.originY
    }
    onVisibleChanged: {
        if (!visible)
            discardDraft()
    }

    function tr(zh: string, en: string): string {
        return dataState.language === "en" ? en : zh
    }

    function profileLabel(name: string): string {
        const labels = dataState.profileLabels
        return dataState.language === "en" && labels && profiles.includes(name)
            ? labels[name] || name : name
    }

    function discardDraft() {
        draft.cpu = -1
        draft.gpu = -1
        draft.seconds = -1
    }

    function applyFans() {
        if (!canAdjustFans || !dirty)
            return
        const values = { seconds: selectedFanDuration }
        if (cpuChanged)
            values.cpu = draft.cpu
        if (gpuChanged)
            values.gpu = draft.gpu
        if (durationChanged && !cpuChanged && !gpuChanged) {
            if (cpuReading >= 0)
                values.cpu = cpuReading
            else
                values.gpu = gpuReading
        }
        command("fans", JSON.stringify(values))
    }

    function selectProfile(name) {
        discardDraft()
        command("profile", name)
    }

    function closePanel() {
        discardDraft()
        command("close", "")
    }

    function profileStyle(name) {
        switch (name) {
        case "性能优先":
            return { glyph: "battery-profile-performance-symbolic", tint: Kirigami.Theme.neutralTextColor }
        case "安静节能":
            return { glyph: "audio-volume-muted-symbolic", tint: Kirigami.Theme.visitedLinkColor }
        case "电池续航":
            return { glyph: "battery-profile-powersave-symbolic", tint: Kirigami.Theme.positiveTextColor }
        default:
            return { glyph: "battery-profile-balanced-symbolic", tint: Kirigami.Theme.linkColor }
        }
    }

    Shortcut {
        sequences: [StandardKey.Cancel]
        enabled: panel.visible
        onActivated: {
            if (panel.review && !panel.working)
                panel.command("cancel", "")
            else
                panel.closePanel()
        }
    }

    component HeaderButton: PlasmaComponents3.ToolButton {
        id: button
        display: Controls.AbstractButton.IconOnly
        PlasmaComponents3.ToolTip { text: button.text }
    }

    component SectionTitle: RowLayout {
        id: section
        property string glyph
        property string title

        Layout.minimumWidth: implicitWidth
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Icon {
            source: section.glyph
            Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
            Layout.preferredHeight: Layout.preferredWidth
        }
        PlasmaExtras.Heading {
            Layout.fillWidth: true
            level: 4
            text: section.title
            wrapMode: Text.NoWrap
        }
    }

    component RoundedSurface: Rectangle {
        radius: Kirigami.Units.smallSpacing * 1.5
        color: Kirigami.Theme.alternateBackgroundColor
        border.color: Qt.alpha(Kirigami.Theme.textColor, 0.18)
    }

    component PanelComboBox: PlasmaComponents3.ComboBox {
        id: combo
        property string glyph

        implicitHeight: Math.round(Kirigami.Units.gridUnit * 1.7)

        contentItem: RowLayout {
            spacing: combo.spacing
            Kirigami.Icon {
                source: combo.glyph
                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                Layout.preferredHeight: Layout.preferredWidth
            }
            PlasmaComponents3.Label {
                Layout.fillWidth: true
                font: combo.font
                text: combo.displayText
                textFormat: Text.PlainText
                elide: Text.ElideRight
                color: combo.enabled ? Kirigami.Theme.textColor : panel.Kirigami.Theme.textColor
            }
        }
        delegate: PlasmaComponents3.ItemDelegate {
            id: option
            required property int index
            required property var model

            width: ListView.view.width
            text: model[combo.textRole]
            highlighted: combo.highlightedIndex === index
            contentItem: PlasmaComponents3.Label {
                font: option.font
                text: option.text
                textFormat: Text.PlainText
                elide: Text.ElideRight
                verticalAlignment: Text.AlignVCenter
            }
        }
    }

    component FanControl: ColumnLayout {
        id: fan
        property string title
        property string readout
        property int reading: -1
        property int adjustment: -1
        signal adjusted(int amount)

        spacing: Kirigami.Units.smallSpacing
        RowLayout {
            Layout.fillWidth: true
            PlasmaComponents3.Label { text: fan.title }
            PlasmaExtras.DescriptiveLabel {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignRight
                text: fan.readout
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }
        }
        RowLayout {
            Layout.fillWidth: true
            PlasmaComponents3.Slider {
                objectName: fan.objectName + "Slider"
                Layout.fillWidth: true
                enabled: panel.canAdjustFans && fan.reading >= 0
                from: 0
                to: 255
                stepSize: 1
                value: fan.adjustment >= 0 ? fan.adjustment : Math.max(0, fan.reading)
                Accessible.name: fan.title + panel.tr("增量", " boost")
                onMoved: fan.adjusted(Math.round(value))
            }
            PlasmaComponents3.Label {
                horizontalAlignment: Text.AlignRight
                Layout.preferredWidth: Kirigami.Units.gridUnit * 3
                objectName: fan.objectName + "Boost"
                text: {
                    if (fan.reading < 0)
                        return panel.tr("不可调", "N/A")
                    const boost = fan.adjustment >= 0 ? fan.adjustment : fan.reading
                    return boost === 0 ? panel.tr("自动", "Auto") : "+" + boost
                }
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        PlasmaExtras.PlasmoidHeading {
            leftPadding: Kirigami.Units.smallSpacing
            rightPadding: Kirigami.Units.smallSpacing
            topPadding: Kirigami.Units.smallSpacing
            bottomPadding: Kirigami.Units.smallSpacing

            contentItem: RowLayout {
                spacing: Kirigami.Units.smallSpacing

                HeaderButton {
                    objectName: "backButton"
                    text: panel.review ? panel.tr("返回", "Back") : panel.tr("关闭", "Close")
                    icon.name: panel.review ? "go-previous-symbolic" : "window-close-symbolic"
                    enabled: !panel.review || !panel.working
                    onClicked: panel.review ? panel.command("cancel", "") : panel.closePanel()
                }
                PlasmaExtras.Heading {
                    Layout.fillWidth: true
                    level: 1
                    elide: Text.ElideRight
                    wrapMode: Text.NoWrap
                    objectName: "panelHeading"
                    text: panel.tr("电源管理", "Power")
                }
                HeaderButton {
                    objectName: "settingsButton"
                    text: panel.tr("设置", "Settings")
                    icon.name: "configure"
                    onClicked: {
                        panel.discardDraft()
                        panel.command("settings", "")
                    }
                }
                HeaderButton {
                    objectName: "pinButton"
                    text: panel.pinned ? panel.tr("取消固定", "Unpin panel") : panel.tr("固定面板", "Pin panel")
                    icon.name: panel.pinned ? "window-unpin" : "window-pin"
                    checkable: true
                    checked: panel.pinned
                    onClicked: panel.pinned = checked
                }
            }
        }

        PlasmaComponents3.ScrollView {
            id: overviewScroll
            objectName: "overviewScroll"
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: !panel.review
            contentWidth: availableWidth
            contentHeight: overview.implicitHeight
            Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff

            ColumnLayout {
                id: overview
                width: overviewScroll.availableWidth
                spacing: Kirigami.Units.largeSpacing

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.topMargin: Kirigami.Units.largeSpacing
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                    spacing: Kirigami.Units.smallSpacing

                    SectionTitle {
                        Layout.fillWidth: true
                        glyph: "battery-good-symbolic"
                        title: panel.tr("电源状态", "Power status")
                    }
                    PlasmaComponents3.Label {
                        Layout.fillWidth: true
                        Layout.leftMargin: Kirigami.Units.iconSizes.smallMedium + Kirigami.Units.largeSpacing
                        objectName: "powerSummary"
                        text: panel.dataState.summary || panel.tr("正在读取电源状态…", "Reading power status…")
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                    }
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                    spacing: Kirigami.Units.smallSpacing

                    RowLayout {
                        Layout.fillWidth: true
                        SectionTitle {
                            glyph: "dashboard-show-symbolic"
                            title: panel.tr("性能方案", "Profiles")
                        }
                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            horizontalAlignment: Text.AlignRight
                            objectName: "profileTitle"
                            text: panel.profileLabel(panel.dataState.title || panel.dataState.selected
                                || panel.tr("自定义", "Custom"))
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }
                    }
                    GridLayout {
                        Layout.fillWidth: true
                        uniformCellWidths: true
                        visible: panel.profiles.length > 0
                        columns: panel.profiles.length > 1 ? 2 : 1
                        rowSpacing: Kirigami.Units.smallSpacing
                        columnSpacing: Kirigami.Units.smallSpacing
                        Repeater {
                            model: panel.profiles
                            PlasmaComponents3.RadioDelegate {
                                id: profile
                                required property string modelData
                                objectName: "profile:" + modelData
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                Layout.minimumHeight: Kirigami.Units.gridUnit * 2
                                leftPadding: Kirigami.Units.smallSpacing * 2
                                rightPadding: leftPadding
                                topPadding: Kirigami.Units.smallSpacing
                                bottomPadding: topPadding
                                text: panel.profileLabel(modelData)
                                font.weight: checked ? Font.DemiBold : Font.Normal
                                readonly property var style: panel.profileStyle(modelData)
                                icon.name: style.glyph
                                icon.width: Kirigami.Units.iconSizes.smallMedium
                                icon.height: Kirigami.Units.iconSizes.smallMedium
                                checkable: false
                                checked: panel.dataState.selected === modelData
                                Accessible.checkable: true
                                Accessible.checked: checked
                                enabled: panel.canModify && !panel.pending

                                background: RoundedSurface {
                                    readonly property color accent: Kirigami.Theme.highlightColor
                                    color: Qt.tint(Kirigami.Theme.alternateBackgroundColor, Qt.alpha(accent, profile.down ? 0.32
                                        : profile.checked ? 0.22 : profile.hovered ? 0.13 : 0))
                                    border.color: profile.visualFocus || profile.checked
                                        ? Qt.alpha(accent, profile.visualFocus ? 1 : 0.75)
                                        : Qt.alpha(Kirigami.Theme.textColor, profile.hovered ? 0.30 : 0.18)
                                    border.width: profile.visualFocus ? 2 : 1
                                    opacity: profile.enabled ? 1 : 0.65
                                }

                                contentItem: RowLayout {
                                    spacing: profile.spacing

                                    Kirigami.Icon {
                                        source: profile.icon.name
                                        isMask: true
                                        color: Qt.tint(Kirigami.Theme.textColor, Qt.alpha(profile.style.tint, 0.78))
                                        Layout.preferredWidth: profile.icon.width
                                        Layout.preferredHeight: profile.icon.height
                                    }
                                    PlasmaComponents3.Label {
                                        Layout.fillWidth: true
                                        font: profile.font
                                        text: profile.text
                                        textFormat: Text.PlainText
                                        elide: Text.ElideRight
                                    }
                                    Item {
                                        Layout.preferredWidth: profile.implicitIndicatorWidth
                                    }
                                }

                                PlasmaComponents3.ToolTip {
                                    text: profile.text
                                    textFormat: Text.PlainText
                                }

                                onClicked: panel.selectProfile(modelData)
                            }
                        }
                    }
                    RowLayout {
                        Layout.fillWidth: true

                        PlasmaComponents3.Label { text: panel.tr("自定义方案", "Custom profiles") }
                        PanelComboBox {
                            objectName: "customProfileBox"
                            readonly property int selectedIndex: panel.customProfiles.indexOf(panel.dataState.selected)

                            Layout.fillWidth: true
                            implicitWidth: Kirigami.Units.gridUnit * 12
                            glyph: "view-list-details-symbolic"
                            Accessible.name: panel.tr("自定义方案", "Custom profiles")
                            textRole: "modelData"
                            model: panel.customProfiles
                            currentIndex: selectedIndex
                            displayText: !count ? panel.tr("暂无自定义方案", "No custom profiles")
                                : selectedIndex < 0 ? panel.tr("选择自定义方案", "Select a profile")
                                : panel.dataState.selected
                            enabled: count > 0 && panel.canModify && !panel.pending
                            onActivated: index => panel.selectProfile(textAt(index))
                        }
                    }
                }

                Kirigami.Separator {
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                    Layout.bottomMargin: Kirigami.Units.largeSpacing
                    spacing: Kirigami.Units.smallSpacing

                    SectionTitle {
                        Layout.fillWidth: true
                        glyph: "temperature-normal-symbolic"
                        title: panel.tr("风扇临时调节", "Temporary fan settings")
                    }
                    PlasmaComponents3.Frame {
                        objectName: "fanFrame"
                        Layout.fillWidth: true
                        padding: Kirigami.Units.smallSpacing * 2
                        background: RoundedSurface {}

                        contentItem: ColumnLayout {
                            spacing: Kirigami.Units.smallSpacing
                            FanControl {
                                objectName: "cpu"
                                Layout.fillWidth: true
                                title: panel.tr("CPU 风扇", "CPU fan")
                                readout: panel.dataState.cpuText || ""
                                reading: panel.cpuReading
                                adjustment: draft.cpu
                                onAdjusted: amount => draft.cpu = amount
                            }
                            FanControl {
                                objectName: "gpu"
                                Layout.fillWidth: true
                                title: panel.tr("GPU 风扇", "GPU fan")
                                readout: panel.dataState.gpuText || ""
                                reading: panel.gpuReading
                                adjustment: draft.gpu
                                onAdjusted: amount => draft.gpu = amount
                            }
                        }
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        visible: panel.showFanActions
                        PlasmaComponents3.Label {
                            Layout.fillWidth: true
                            text: panel.tr("持续时间", "Duration")
                        }
                        PanelComboBox {
                            objectName: "fanDuration"
                            implicitWidth: Kirigami.Units.gridUnit * 8
                            glyph: "chronometer-symbolic"
                            textRole: "label"
                            valueRole: "seconds"
                            model: [
                                { label: panel.tr("不限时", "No time limit"), seconds: 0 },
                                { label: panel.tr("5 分钟", "5 min"), seconds: 300 },
                                { label: panel.tr("15 分钟", "15 min"), seconds: 900 },
                                { label: panel.tr("30 分钟", "30 min"), seconds: 1800 }
                            ]
                            currentValue: panel.selectedFanDuration
                            enabled: panel.canAdjustFans && panel.hasAdjustableFan
                            Accessible.name: panel.tr("风扇调节时长", "Fan adjustment duration")
                            onActivated: draft.seconds = currentValue
                        }
                    }
                }
            }
        }

        PlasmaComponents3.ScrollView {
            id: reviewScroll
            objectName: "reviewScroll"
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: !!panel.review
            contentWidth: availableWidth
            contentHeight: reviewBody.implicitHeight
            Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff

            ColumnLayout {
                id: reviewBody
                width: reviewScroll.availableWidth
                spacing: Kirigami.Units.largeSpacing

                PlasmaExtras.Heading {
                    Layout.fillWidth: true
                    Layout.topMargin: Kirigami.Units.largeSpacing
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                    level: 3
                    text: panel.tr("确认临时应用", "Review changes")
                }
                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    Layout.bottomMargin: Kirigami.Units.largeSpacing
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    Layout.rightMargin: Kirigami.Units.largeSpacing
                    text: panel.review
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                }
            }
        }

        PlasmaExtras.PlasmoidHeading {
            position: Controls.ToolBar.Footer
            padding: Kirigami.Units.largeSpacing

            contentItem: ColumnLayout {
                spacing: Kirigami.Units.smallSpacing

                PlasmaComponents3.Label {
                    Layout.fillWidth: true
                    visible: !!text
                    text: panel.notice
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    elide: Text.ElideRight
                    maximumLineCount: 3
                }
                RowLayout {
                    Layout.fillWidth: true
                    visible: panel.pending && !panel.review || panel.working
                    PlasmaComponents3.BusyIndicator {
                        visible: panel.working
                        running: visible
                        Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                        Layout.preferredHeight: Layout.preferredWidth
                    }
                    PlasmaComponents3.Label {
                        objectName: "pendingStatus"
                        Layout.fillWidth: true
                        visible: !!text
                        text: {
                            if (panel.review)
                                return ""
                            if (panel.recovery)
                                return panel.tr("等待恢复", "Waiting to restore settings")
                            if (!panel.pending)
                                return ""
                            if (panel.temporary && panel.unlimited)
                                return panel.tr("风扇临时调节 · 不限时", "Temporary fan settings · No time limit")
                            const time = Math.floor(panel.remaining / 60) + ":"
                                + ("0" + panel.remaining % 60).slice(-2)
                            return panel.temporary
                                ? panel.tr("风扇临时调节 · 剩余 %1", "Temporary fan settings · %1 left").arg(time)
                                : panel.tr("方案试用 · 剩余 %1", "Profile preview · %1 left").arg(time)
                        }
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    PlasmaComponents3.Button {
                        objectName: "autoFansButton"
                        visible: panel.showFanActions && !panel.pending
                        text: panel.tr("双风扇自动", "Set both fans to auto")
                        enabled: panel.canAdjustFans && ((draft.cpu < 0 ? panel.cpuReading : draft.cpu) > 0
                            || (draft.gpu < 0 ? panel.gpuReading : draft.gpu) > 0)
                        onClicked: {
                            if (panel.cpuReading >= 0)
                                draft.cpu = 0
                            if (panel.gpuReading >= 0)
                                draft.gpu = 0
                        }
                    }
                    Item { Layout.fillWidth: true }
                    PlasmaComponents3.Button {
                        objectName: "cancelButton"
                        visible: !!panel.review
                        enabled: !panel.working
                        text: panel.tr("取消", "Cancel")
                        onClicked: panel.command("cancel", "")
                    }
                    PlasmaComponents3.Button {
                        objectName: "confirmButton"
                        visible: !!panel.review
                        enabled: panel.canModify
                        text: panel.tr("临时应用", "Try changes")
                        onClicked: panel.command("confirm", "")
                    }
                    PlasmaComponents3.Button {
                        objectName: "revertButton"
                        visible: !panel.review && panel.pending
                        enabled: !panel.working
                        text: panel.tr("恢复", "Revert")
                        onClicked: {
                            panel.discardDraft()
                            panel.command("revert", "")
                        }
                    }
                    PlasmaComponents3.Button {
                        objectName: "keepButton"
                        visible: !panel.review && panel.pending && !panel.temporary && !panel.recovery
                        enabled: !panel.working && panel.remaining > 0
                        text: panel.tr("保留", "Keep")
                        onClicked: panel.command("keep", "")
                    }
                    PlasmaComponents3.Button {
                        objectName: "applyFansButton"
                        visible: panel.showFanActions
                        text: !panel.temporary ? panel.tr("临时应用", "Try changes")
                            : panel.selectedFanDuration === 0 ? panel.tr("更新调节", "Update fans")
                            : panel.tr("更新并重新计时", "Update and restart timer")
                        enabled: panel.canAdjustFans && panel.dirty
                        onClicked: panel.applyFans()
                    }
                }
            }
        }
    }
}
