import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// 工作台内置「设置」页：替代原来的独立 PyQt5 / Fluent 配置编辑器。
// 与主界面共用 PySide6 / Qt Quick 及 Theme 单例，只发布一个程序。
Rectangle {
    id: page
    objectName: "settingsPageView"
    property bool firstRun: false
    color: Theme.surface
    radius: Theme.radiusMd
    border.color: Theme.line
    clip: true

    function loadValues() {
        var c = settings.load()
        usernameField.text = String(c.username || "")
        passwordField.text = String(c.password || "")
        urlField.text = String(c.url || "")
        apiKeyField.text = String(c.api_key || "")
        baseUrlField.text = String(c.base_url || "")
        modelField.text = String(c.model || "")
        maxTokensField.text = String(c.max_tokens === undefined ? 32768 : c.max_tokens)
        temperatureField.text = String(c.temperature === undefined ? 0.3 : c.temperature)
        recordScoreThresholdField.text = String(c.record_score_threshold === undefined ? 70 : c.record_score_threshold)
        scoreThresholdField.text = String(c.score_threshold === undefined ? 80 : c.score_threshold)
        targetAccuracyField.text = String(c.target_accuracy === undefined ? "100" : c.target_accuracy)
        skipRecordModeField.text = String(c.skip_record_mode || "off")
        ttsEngineField.text = String(c.tts_engine || "auto")
        ttsBaseUrlField.text = String(c.tts_base_url || "")
        ttsApiKeyField.text = String(c.tts_api_key || "")
        ttsModelField.text = String(c.tts_model || "tts-1")
        ttsVoiceField.text = String(c.tts_voice || "")
        ttsProxyField.text = String(c.tts_proxy || "")
        sttEngineField.text = String(c.stt_engine || "off")
        sttBaseUrlField.text = String(c.stt_base_url || "")
        sttApiKeyField.text = String(c.stt_api_key || "")
        sttModelField.text = String(c.stt_model || "whisper-1")
        browserField.text = String(c.browser || "edge")
        tokenField.text = String(c.token_full || "")
        debugCheck.checked = !!c.debug_mode
        screenshotCheck.checked = !!c.screenshot
        answerApiCheck.checked = c.answer_api_enabled !== false
        layuiBetaCheck.checked = String(c.ui_backend || "qt").toLowerCase() === "layui"
    }

    function saveValues() {
        var ok = settings.save({
            "username": usernameField.text,
            "password": passwordField.text,
            "url": urlField.text,
            "token_full": tokenField.text,
            "api_key": apiKeyField.text,
            "base_url": baseUrlField.text,
            "model": modelField.text,
            "max_tokens": maxTokensField.text,
            "temperature": temperatureField.text,
            "record_score_threshold": recordScoreThresholdField.text,
            "score_threshold": scoreThresholdField.text,
            "target_accuracy": targetAccuracyField.text,
            "skip_record_mode": skipRecordModeField.text,
            "debug_mode": debugCheck.checked,
            "tts_engine": ttsEngineField.text,
            "tts_base_url": ttsBaseUrlField.text,
            "tts_api_key": ttsApiKeyField.text,
            "tts_model": ttsModelField.text,
            "tts_voice": ttsVoiceField.text,
            "tts_proxy": ttsProxyField.text,
            "stt_engine": sttEngineField.text,
            "stt_base_url": sttBaseUrlField.text,
            "stt_api_key": sttApiKeyField.text,
            "stt_model": sttModelField.text,
            "browser": browserField.text,
            "screenshot": screenshotCheck.checked,
            "answer_api_enabled": answerApiCheck.checked,
            "ui_backend": layuiBetaCheck.checked ? "layui" : "qt",
            "theme_mode": PlatformInfo.themeMode,
            "animations_enabled": PlatformInfo.animationsEnabled
        })
        statusText.text = ok
            ? (page.firstRun ? "配置已保存，窗口即将关闭，请重新启动程序。"
                             : "设置已保存。外观已生效，其余设置重启后生效。")
            : "保存失败，请检查程序目录是否可写。"
        statusText.color = ok ? Theme.success : Theme.error
        if (ok) Qt.callLater(page.loadValues)
    }

    Component.onCompleted: loadValues()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 24
        spacing: 16

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 4
            UiText { text: page.firstRun ? "开始配置" : "偏好与连接"; font.pixelSize: 19; font.weight: Font.DemiBold; Layout.fillWidth: true }
            UiText {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                color: Theme.muted
                font.pixelSize: 13
                text: page.firstRun
                    ? "首次使用：请填写 U 校园账号与 AI 接口信息，点击「保存设置」后重新启动程序。"
                    : "外观可即时预览，点击保存后保留；其他设置重启后生效。"
            }
        }

        ScrollView {
            id: formScroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumHeight: 0
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: formScroll.availableWidth
                spacing: 14

                UiText { text: "外观与动效"; font.pixelSize: 15; font.weight: Font.DemiBold; color: Theme.ink; Layout.fillWidth: true; Layout.topMargin: 4 }
                Rectangle { Layout.fillWidth: true; height: 1; color: Theme.subtleLine }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    ColumnLayout {
                        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4
                        UiText { text: "深色模式"; font.pixelSize: 14; font.weight: Font.Medium; Layout.fillWidth: true }
                        UiText {
                            Layout.fillWidth: true; wrapMode: Text.Wrap; font.pixelSize: 12; color: Theme.muted
                            text: PlatformInfo.themeOverridden ? "主题由启动环境固定"
                                : PlatformInfo.themeMode === "system" ? "正在跟随系统外观" : "已手动选择" + (Theme.dark ? "深色" : "浅色") + "外观"
                        }
                    }
                    ActionButton {
                        objectName: "followSystemTheme"; text: "跟随系统"; quiet: true; accented: true
                        enabled: !PlatformInfo.themeOverridden && PlatformInfo.themeMode !== "system"
                        onClicked: settings.previewAppearance("system", PlatformInfo.animationsEnabled)
                    }
                    UiSwitch {
                        objectName: "darkModeSwitch"; checked: Theme.dark
                        enabled: !PlatformInfo.themeOverridden
                        Accessible.name: "深色模式"; hint: "切换浅色与深色外观，点击保存后保留"
                        onToggled: settings.previewAppearance(checked ? "dark" : "light", PlatformInfo.animationsEnabled)
                    }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    ColumnLayout {
                        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4
                        UiText { text: "界面动画"; font.pixelSize: 14; font.weight: Font.Medium; Layout.fillWidth: true }
                        UiText {
                            Layout.fillWidth: true; wrapMode: Text.Wrap; font.pixelSize: 12; color: Theme.muted
                            text: !PlatformInfo.animationsEnabled ? "已关闭页面和控件的过渡效果"
                                : PlatformInfo.reducedMotion ? "系统或启动设置要求减少动态效果，动画暂不播放" : "页面切换、按钮反馈和进度平滑过渡"
                        }
                    }
                    UiSwitch {
                        objectName: "animationsSwitch"; checked: PlatformInfo.animationsEnabled
                        Accessible.name: "界面动画"; hint: "开启或关闭界面过渡效果，点击保存后保留"
                        onToggled: settings.previewAppearance(PlatformInfo.themeMode, checked)
                    }
                }

                RowLayout {
                    visible: PlatformInfo.isWindows
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "Windows 界面"; font.pixelSize: 14; font.weight: Font.Medium; Layout.fillWidth: true }
                    UiSwitch {
                        id: layuiBetaCheck; objectName: "layuiBetaSwitch"
                        text: "使用 LayUI-WPF Beta（重启后生效）"
                        checked: false
                        hint: "默认使用原 Qt Quick 界面，开启后 Windows 下次启动使用 LayUI-WPF Beta"
                    }
                }
                UiText { text: "账号与登录"; font.pixelSize: 15; font.weight: Font.DemiBold; color: Theme.ink; Layout.fillWidth: true; Layout.topMargin: 10 }
                Rectangle { Layout.fillWidth: true; height: 1; color: Theme.subtleLine }

                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "账号"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: usernameField; objectName: "cfg_username"; placeholderText: "U 校园账号 / 学号" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "密码"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: passwordField; objectName: "cfg_password"; echoMode: TextInput.Password; passwordCharacter: "•"; placeholderText: "U 校园密码" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "登录地址"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: urlField; objectName: "cfg_url"; placeholderText: "SSO 登录地址" }
                }

                UiText { text: "AI 接口"; font.pixelSize: 15; font.weight: Font.DemiBold; color: Theme.ink; Layout.fillWidth: true; Layout.topMargin: 10 }
                Rectangle { Layout.fillWidth: true; height: 1; color: Theme.subtleLine }

                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "API Key"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: apiKeyField; objectName: "cfg_api_key"; placeholderText: "必填，例如 sk-..." }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "API 地址"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: baseUrlField; objectName: "cfg_base_url"; placeholderText: "例如 https://api.moonshot.cn/v1" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "模型名称"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: modelField; objectName: "cfg_model"; placeholderText: "例如 kimi-k2-turbo-preview" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "最大 Token 数"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: maxTokensField; objectName: "cfg_max_tokens"; placeholderText: "32768" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "温度 (0-2)"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: temperatureField; objectName: "cfg_temperature"; placeholderText: "0.3" }
                }

                UiText { text: "语音服务、浏览器与高级"; font.pixelSize: 15; font.weight: Font.DemiBold; color: Theme.ink; Layout.fillWidth: true; Layout.topMargin: 10 }
                Rectangle { Layout.fillWidth: true; height: 1; color: Theme.subtleLine }

                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "浏览器"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: browserField; objectName: "cfg_browser"; placeholderText: "edge（默认）/ chrome" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "录音、朗读达标分"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: recordScoreThresholdField; objectName: "cfg_record_score_threshold"; placeholderText: "70（0-100）" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "其余题型达标分"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: scoreThresholdField; objectName: "cfg_score_threshold"; placeholderText: "80（0-100）" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "目标正确率"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: targetAccuracyField; objectName: "cfg_target_accuracy"; placeholderText: "100，或 85 / 80-90（实验性）" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "跟读跳过"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: skipRecordModeField; objectName: "cfg_skip_record_mode"; placeholderText: "off / follow_aloud / all（实验性）" }
                }

                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS 引擎"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsEngineField; objectName: "cfg_tts_engine"; placeholderText: "auto / edge / sapi / local / openai / off" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS 服务地址"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsBaseUrlField; objectName: "cfg_tts_base_url"; placeholderText: "OpenAI 兼容，例如 http://127.0.0.1:8880/v1" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS API Key"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsApiKeyField; objectName: "cfg_tts_api_key"; echoMode: TextInput.Password; placeholderText: "本地服务可留空" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS 模型"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsModelField; objectName: "cfg_tts_model"; placeholderText: "tts-1 或本地服务模型名" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS 音色（可选）"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsVoiceField; objectName: "cfg_tts_voice"; placeholderText: "留空使用引擎默认英语音色" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "TTS 代理（可选）"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: ttsProxyField; objectName: "cfg_tts_proxy"; placeholderText: "例如 http://127.0.0.1:7890" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "STT 引擎"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: sttEngineField; objectName: "cfg_stt_engine"; placeholderText: "off / local / openai" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "STT 服务地址"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: sttBaseUrlField; objectName: "cfg_stt_base_url"; placeholderText: "OpenAI 兼容，例如 http://127.0.0.1:9000/v1" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "STT API Key"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: sttApiKeyField; objectName: "cfg_stt_api_key"; echoMode: TextInput.Password; placeholderText: "本地服务可留空" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "STT 模型"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    ConfigField { id: sttModelField; objectName: "cfg_stt_model"; placeholderText: "whisper-1 或本地服务模型名" }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "Token（可选）"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13; Layout.alignment: Qt.AlignTop }
                    TextArea {
                        id: tokenField
                        objectName: "cfg_token_full"
                        Layout.fillWidth: true; Layout.minimumWidth: 0
                        Layout.preferredHeight: 88
                        wrapMode: TextEdit.Wrap
                        selectByMouse: true
                        color: Theme.ink
                        placeholderText: "可选：完整的 U 校园 Token / Cookie 字符串"
                        placeholderTextColor: Theme.muted
                        font.family: Theme.fontFamily
                        font.pixelSize: 13
                        leftPadding: 12; rightPadding: 12; topPadding: 8; bottomPadding: 8
                        background: Rectangle {
                            radius: Theme.radiusSm; color: tokenField.activeFocus ? Theme.surface : Theme.field; border.width: tokenField.activeFocus ? 2 : 1
                            border.color: tokenField.activeFocus ? Theme.accent : Theme.line
                        }
                    }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "调试模式"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    UiCheck { id: debugCheck; objectName: "cfg_debug_mode"; text: "启用详细日志"; checked: false; Layout.fillWidth: true }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "识图模式"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    UiCheck { id: screenshotCheck; objectName: "cfg_screenshot"; text: "题目截图发送给模型（需支持识图）"; checked: false; Layout.fillWidth: true }
                }
                RowLayout {
                    Layout.fillWidth: true; spacing: 16
                    UiText { text: "官方答案接口"; Layout.preferredWidth: 128; color: Theme.secondary; font.pixelSize: 13 }
                    UiCheck { id: answerApiCheck; objectName: "cfg_answer_api_enabled"; text: "启用实验性官方答案接口"; checked: true; Layout.fillWidth: true }
                }
            }
        }

        Rectangle { Layout.fillWidth: true; height: 1; color: Theme.subtleLine }

        RowLayout {
            Layout.fillWidth: true; spacing: 12
            UiText { id: statusText; text: ""; color: Theme.muted; font.pixelSize: 13; Layout.fillWidth: true; wrapMode: Text.Wrap }
            ActionButton { objectName: "saveSettings"; text: "保存设置"; iconName: "check"; primary: true; implicitWidth: 128; implicitHeight: 40; onClicked: page.saveValues() }
        }
    }
}
