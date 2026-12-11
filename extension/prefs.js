import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import {addEventSource} from './eventPrefs.js';
import Gtk from 'gi://Gtk';
import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';
import {panelStyles, detailStyles} from './display.js';

import {actionPath, openScheduleWindow} from './settings.js';

// Runs a collector command and reports its error text, or null on success.
function runTool(executable, args, input, finish) {
    try {
        const flags = Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_PIPE;
        const process = Gio.Subprocess.new([executable, ...args], flags);
        process.communicate_utf8_async(input, null, (child, result) => {
            try {
                const [, , error] = child.communicate_utf8_finish(result);
                finish(child.get_successful() ? null : (error?.trim() || '허브 요청을 처리할 수 없어.'));
            } catch (_) { finish('허브 요청을 처리할 수 없어.'); }
        });
    } catch (_) { finish('허브 연결 프로그램을 실행할 수 없어.'); }
}

// Applies a changed hub setting by restarting the collector, or says when that has to wait.
function restartTray(actions) {
    if (!actions.get_action_enabled('reload')) return '트레이를 다시 시작하면 적용돼.';
    actions.activate_action('reload', null);
    return '트레이 다시 시작 중';
}

function hubState(actions) {
    try {
        return JSON.parse(actions.get_action_state('hub')?.deepUnpack() || 'null');
    } catch (_) {
        return null;
    }
}

function addHubConnection(page, executable, actions) {
    const group = new Adw.PreferencesGroup({title: '허브 연결'});
    const method = new Adw.ComboRow({title: '연결 방식', model: Gtk.StringList.new(['SSH', 'HTTPS'])});
    const address = new Adw.EntryRow({title: 'SSH 주소 (계정@호스트)'});
    const code = new Adw.PasswordEntryRow({title: '초대 코드', visible: false});
    const row = new Adw.ActionRow({title: '허브에 연결'});
    const connect = new Gtk.Button({label: '연결', valign: Gtk.Align.CENTER, sensitive: false});
    row.add_suffix(connect);
    const connected = new Adw.ActionRow({title: '연결됨', visible: false});
    const disconnect = new Gtk.Button({label: '연결 해제', valign: Gtk.Align.CENTER});
    connected.add_suffix(disconnect);
    const form = [method, address, code, row];
    for (const item of [connected, ...form]) group.add(item);
    page.add(group);

    const addresses = ['', ''];
    let previous = 0;
    let busy = false;
    const update = () => {
        connect.sensitive = !busy && Boolean(address.text.trim()) && (!method.selected || Boolean(code.text.trim()));
        disconnect.sensitive = !busy;
    };
    method.connect('notify::selected', () => {
        addresses[previous] = address.text;
        previous = method.selected;
        address.title = previous ? 'HTTPS 주소' : 'SSH 주소 (계정@호스트)';
        address.text = addresses[previous];
        code.visible = Boolean(previous);
        update();
    });
    address.connect('changed', update);
    code.connect('changed', update);
    connect.connect('clicked', () => {
        busy = true;
        method.sensitive = address.sensitive = code.sensitive = false;
        row.subtitle = '허브 연결 확인 중';
        update();
        const input = JSON.stringify(method.selected
            ? {transport: 'https', address: address.text, code: code.text}
            : {transport: 'ssh', address: address.text});
        runTool(executable, ['hub-setup'], input + '\n', error => {
            busy = false;
            method.sensitive = address.sensitive = code.sensitive = true;
            if (error) row.subtitle = error;
            else {
                code.text = '';
                row.subtitle = '연결됨 · ' + restartTray(actions);
            }
            update();
        });
    });
    disconnect.connect('clicked', () => {
        busy = true;
        update();
        runTool(executable, ['hub-disconnect'], '', error => {
            busy = false;
            connected.subtitle = error ?? '연결 해제됨 · ' + restartTray(actions);
            update();
        });
    });
    // The collector reports the saved hub; until it restarts, a fresh connection is shown on the form row.
    return hub => {
        const linked = Boolean(hub?.transport);
        connected.visible = linked;
        for (const item of form) item.visible = !linked && (item !== code || Boolean(method.selected));
        // The hub host shares its own usage and has no connection to remove.
        const host = hub?.transport === 'local';
        connected.title = host ? '이 기기가 허브' : '연결됨';
        disconnect.visible = !host;
        if (linked && !busy) {
            connected.subtitle = host ? (hub.online ? '' : '허브 저장소를 읽을 수 없음')
                : (hub.transport === 'https' ? 'HTTPS' : 'SSH') + ' · ' + hub.address
                + (hub.online ? '' : ' · 연결 안 됨');
        }
    };
}

const runnerText = {
    local: '허브에 연결하지 않아 이 기기에서 예약을 실행해.',
    runner: '이 기기가 예약 호출과 주간 자동 깨우기를 맡고 있어.',
    standby: '다른 기기가 예약을 맡고 있어. 켜면 이 기기로 옮겨.',
    offline: '허브 연결 안 됨 · 다시 연결될 때까지 예약 호출을 쉬어.',
    claiming: '이 기기로 옮기는 중 · 허브와 다음 동기화 때 적용돼.',
    releasing: '예약 실행을 넘기는 중 · 허브와 다음 동기화 때 적용돼.',
};

export default class Preferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        window.title = '트레이 설정';
        const settings = this.getSettings();
        const page = new Adw.PreferencesPage();
        const group = new Adw.PreferencesGroup({title: '표시'});
        page.add(group);
        window.add(page);
        const handlers = [];
        for (const [key, title, options] of [
            ['panel-position', '패널 위치', {left: '왼쪽 위', right: '오른쪽 위'}],
            ['panel-style', '표시 방식', panelStyles],
            ['layout', '상세 메뉴 모양', detailStyles],
        ]) {
            const keys = Object.keys(options);
            const row = new Adw.ComboRow({
                title, model: Gtk.StringList.new(Object.values(options)),
                selected: keys.indexOf(settings.get_string(key)),
            });
            group.add(row);
            row.connect('notify::selected', () => {
                const value = keys[row.selected];
                if (value && settings.get_string(key) !== value) settings.set_string(key, value);
            });
            handlers.push(settings.connect('changed::' + key, () => {
                row.selected = keys.indexOf(settings.get_string(key));
            }));
        }
        addEventSource(page, window);
        const actions = Gio.DBusActionGroup.get(Gio.DBus.session, 'org.gnome.Shell', actionPath);
        const executable = this.dir.get_child('ai-usage-tray').get_path();
        const syncHub = addHubConnection(page, executable, actions);
        const schedules = new Adw.PreferencesGroup({title: '예약'});
        page.add(schedules);
        const runner = new Adw.SwitchRow({title: '이 기기에서 예약 실행'});
        schedules.add(runner);
        let showing = false;
        let runnerBusy = false;
        runner.connect('notify::active', () => {
            if (showing || runnerBusy) return;
            runnerBusy = true;
            runner.sensitive = false;
            runTool(executable, ['hub-runner', runner.active ? 'on' : 'off'], '', error => {
                runnerBusy = false;
                if (error) window.add_toast(new Adw.Toast({title: error}));
                else restartTray(actions);
                sync();
            });
        });
        const rows = new Map();
        const scheduleRows = [];
        for (const service of ['Claude', 'Codex']) {
            const row = new Adw.ActionRow({title: service + ' 예약', activatable: true, use_markup: false});
            row.add_suffix(new Gtk.Image({icon_name: 'window-new-symbolic'}));
            row.connect('activated', () => {
                try {
                    openScheduleWindow(this.dir, service, window.get_display().get_app_launch_context());
                } catch (e) {
                    window.add_toast(new Adw.Toast({title: service + ' 예약 창을 열 수 없어.'}));
                    console.error(e);
                }
            });
            schedules.add(row);
            rows.set(service.toLowerCase(), row);
            scheduleRows.push(row);
        }
        const weeklyWake = new Adw.SwitchRow({title: 'Codex 주간 초기화 시 자동 깨우기',
            subtitle: '7일 사용률이 0%로 돌아오면 모델을 한 번 호출해.'});
        settings.bind('codex-weekly-wake', weeklyWake, 'active', Gio.SettingsBindFlags.DEFAULT);
        schedules.add(weeklyWake);
        scheduleRows.push(weeklyWake);
        const updates = new Adw.PreferencesGroup();
        page.add(updates);
        const automatic = new Adw.SwitchRow({title: '자동 업데이트',
            subtitle: '30분마다 새 버전을 확인하고 설치해.'});
        settings.bind('auto-update', automatic, 'active', Gio.SettingsBindFlags.DEFAULT);
        updates.add(automatic);
        const buttons = [['update', '프로그램 업데이트', 'software-update-available-symbolic'],
            ['reload', '트레이 다시 시작', 'view-refresh-symbolic']];
        for (const [key, title, icon_name] of buttons) {
            const row = new Adw.ActionRow({title, activatable: true, use_markup: false});
            row.add_suffix(new Gtk.Image({icon_name}));
            row.connect('activated', () => actions.activate_action(key, null));
            updates.add(row);
            rows.set(key, row);
        }
        const sync = () => {
            const hub = hubState(actions);
            syncHub(hub);
            const scheduling = hub?.scheduling ?? 'local';
            showing = true;
            runner.active = scheduling === 'local' || Boolean(hub?.designated);
            showing = false;
            runner.subtitle = runnerText[scheduling] ?? runnerText.local;
            runner.sensitive = !runnerBusy && scheduling !== 'local';
            // Only the device that runs schedules may change them, so the others show them as unavailable.
            for (const row of scheduleRows) row.sensitive = scheduling === 'local' || scheduling === 'runner';
            for (const [key, row] of rows) {
                const state = actions.get_action_state(key);
                // A panel loaded before this button existed still exports its other actions.
                row.subtitle = state?.deepUnpack() ?? (key === 'reload' && actions.has_action('update')
                    ? '한 번 다시 로그인한 뒤 사용할 수 있어.' : '패널 실행 대기');
                if (buttons.some(([name]) => name === key))
                    row.sensitive = actions.get_action_enabled(key);
            }
        };
        const signals = ['action-added', 'action-removed', 'action-state-changed', 'action-enabled-changed']
            .map(signal => actions.connect_after(signal, sync));
        sync();
        window.connect('close-request', () => {
            for (const id of handlers) settings.disconnect(id);
            for (const id of signals) actions.disconnect(id);
            return false;
        });
    }
}
