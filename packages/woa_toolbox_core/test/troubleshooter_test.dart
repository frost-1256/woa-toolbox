import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:test/test.dart';
import 'package:woa_toolbox_core/woa_toolbox_core.dart';

/// reg.exe / bcdedit をエミュレートするフェイク。値はメモリ上の
/// マップに保持し、reg add で書き換わる（読み戻し検証が通る）。
///
/// 重要: 出力のキーパスは実 reg.exe と同じ正規化形式
/// （`HKEY_LOCAL_MACHINE\...`）で返す。入力は `HKLM` 短縮形でも
/// 出力は必ず長い形式になるのが実機の挙動で、ここを短縮形のまま
/// エコーすると subkeys() の接頭辞バグ（C1）を検出できない。
class _RegRunner implements CommandRunner {
  _RegRunner({required this.values, required this.subkeyMap});

  /// 'HKLM\WOA_OFF\...' -> { 値名: [型, データ文字列] }
  final Map<String, Map<String, List<String>>> values;

  /// キー -> 直下サブキー名
  final Map<String, List<String>> subkeyMap;

  final List<String> calls = [];
  bool bcdRecoveryOff = false;
  bool bcdIgnoreFailures = false;
  bool bcdDebug = true;

  /// {default} に残っている BCD 毒値。
  final Set<String> bcdToxic = {};

  /// 実機の bcdedit 出力に合わせた {default} の device 表記。
  String bcdDevice = 'partition=R:';

  /// 実 reg.exe の出力形式（ルートを正規化）に変換する。
  static String _display(String keyName) =>
      keyName.replaceFirst(r'HKLM\', r'HKEY_LOCAL_MACHINE\');

  CommandResult _ok([String out = 'The operation completed successfully.']) =>
      CommandResult(
          exitCode: 0,
          stdoutBytes: Uint8List.fromList(utf8.encode(out)),
          stderrText: '');

  CommandResult _fail() => CommandResult(
      exitCode: 1,
      stdoutBytes: Uint8List.fromList(utf8.encode(
          'ERROR: The system was unable to find the specified registry key or value.')),
      stderrText:
          'ERROR: The system was unable to find the specified registry key or value.');

  @override
  Future<CommandResult> run(String executable, List<String> args) async {
    calls.add('$executable ${args.join(' ')}');
    if (executable == 'reg') return _reg(args);
    if (executable == 'bcdedit') return _bcdedit(args);
    return _ok();
  }

  CommandResult _reg(List<String> a) {
    final op = a[0];
    if (op == 'load' || op == 'unload') return _ok();
    final keyName = a[1];
    if (op == 'query' && a.contains('/v')) {
      final name = a[a.indexOf('/v') + 1];
      final v = values[keyName]?[name];
      if (v == null) return _fail();
      final data =
          v[0] == 'REG_DWORD' ? '0x${int.parse(v[1]).toRadixString(16)}' : v[1];
      return _ok('\n${_display(keyName)}\n    $name    ${v[0]}    $data\n');
    }
    if (op == 'query') {
      final subs = subkeyMap[keyName];
      if (subs == null && !values.containsKey(keyName)) return _fail();
      final lines = StringBuffer('\n${_display(keyName)}\n');
      for (final s in subs ?? const <String>[]) {
        lines.writeln('${_display(keyName)}\\$s');
      }
      return _ok(lines.toString());
    }
    if (op == 'add') {
      final name = a[a.indexOf('/v') + 1];
      final type = a[a.indexOf('/t') + 1];
      final data = a[a.indexOf('/d') + 1];
      values.putIfAbsent(keyName, () => {})[name] = [type, data];
      return _ok();
    }
    return _ok();
  }

  CommandResult _bcdedit(List<String> a) {
    if (a.contains('/enum')) {
      final toxic = bcdToxic.map((n) => '${n.padRight(24)}Yes').join('\n');
      return _ok('''
Windows Boot Loader
-------------------
identifier              {default}
device                  $bcdDevice
path                    \\Windows\\System32\\winload.efi
osdevice                $bcdDevice
recoveryenabled         ${bcdRecoveryOff ? 'No' : 'Yes'}
debug                   ${bcdDebug ? 'Yes' : 'No'}
${bcdIgnoreFailures ? 'bootstatuspolicy        IgnoreAllFailures' : ''}
$toxic
''');
    }
    if (a.contains('/set')) {
      final name = a[a.length - 2];
      final value = a[a.length - 1];
      if (name == 'recoveryenabled' && value == 'No') bcdRecoveryOff = true;
      if (name == 'bootstatuspolicy' && value == 'IgnoreAllFailures') {
        bcdIgnoreFailures = true;
      }
      if (name == 'debug' && value == 'No') bcdDebug = false;
      return _ok();
    }
    if (a.contains('/deletevalue')) {
      bcdToxic.remove(a.last);
      return _ok();
    }
    return _ok();
  }
}

void main() {
  late Directory tmp;
  late String winDir;
  late String espDir;

  String join(String base, String rel) =>
      '$base${Platform.pathSeparator}${rel.replaceAll('\\', Platform.pathSeparator)}';

  setUp(() async {
    tmp = await Directory.systemTemp.createTemp('woa_troubleshoot');
    winDir = join(tmp.path, 'win');
    espDir = join(tmp.path, 'esp');
    final config = Directory(join(winDir, r'Windows\System32\config'));
    await config.create(recursive: true);
    await File(join(winDir, r'Windows\System32\config\SYSTEM'))
        .writeAsBytes([1, 2, 3]);
    final bcdDir = Directory(join(espDir, r'EFI\Microsoft\Boot'));
    await bcdDir.create(recursive: true);
    await File(join(espDir, r'EFI\Microsoft\Boot\BCD')).writeAsBytes([7]);
  });

  tearDown(() => tmp.delete(recursive: true));

  const mount = r'HKLM\WOA_OFF';

  _RegRunner brokenRunner() => _RegRunner(
        values: {
          '$mount\\Setup\\Status\\SysprepStatus': {
            'GeneralizationState': ['REG_DWORD', '6'],
            'CleanupState': ['REG_DWORD', '1'],
          },
          '$mount\\Setup': {
            'SystemSetupInProgress': ['REG_DWORD', '1'],
            'SetupType': ['REG_DWORD', '2'],
            'CmdLine': ['REG_SZ', r'oobe\setup.exe'],
          },
          '$mount\\Setup\\Status\\ChildCompletion': {
            'setup.exe': ['REG_DWORD', '1'],
          },
          '$mount\\ControlSet001\\Services\\QcTrEE': {
            'Start': ['REG_DWORD', '0'],
          },
          '$mount\\ControlSet001\\Services\\qci2c': {
            'Start': ['REG_DWORD', '3'],
          },
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1E\\2&daba3ff&0': {
            'ConfigFlags': ['REG_DWORD', '0'],
          },
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1B\\2&daba3ff&0': {
            'ConfigFlags': ['REG_DWORD', '0'],
          },
          '$mount\\ControlSet001\\Enum\\ACPI\\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118\\0':
              {
            'ConfigFlags': ['REG_DWORD', '0'],
          },
          '$mount\\ControlSet001\\Control\\Power\\User\\PowerSchemes\\381b4222-f694-41f0-9685-ff5bb260df2e\\54533251-82be-4824-96c1-47b60b740d00\\5d76a2ca-e8c0-402f-a133-2158492d58ad':
              {
            'ACSettingIndex': ['REG_DWORD', '1'],
            'DCSettingIndex': ['REG_DWORD', '0'],
          },
        },
        subkeyMap: {
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1E': ['2&daba3ff&0'],
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1B': ['2&daba3ff&0'],
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1C': <String>[],
          '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0AB0': <String>[],
          '$mount\\ControlSet001\\Enum\\ACPI\\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118':
              ['0'],
        },
      );

  Troubleshooter shooter(CommandRunner r) => Troubleshooter(
        runner: r,
        winDir: winDir,
        espDir: espDir,
        // フェイクの BCD は R: を指す。{default} の向き検証を通すため。
        winPartition: 'R:',
        hostIsWindows: true,
      );

  Finding byId(TroubleshootReport rep, String id) =>
      rep.findings.firstWhere((f) => f.id == id);

  const samMount = r'HKLM\WOA_OFF_SAM';

  String hexOf(List<int> bytes) => bytes
      .map((b) => b.toRadixString(16).padLeft(2, '0'))
      .join()
      .toUpperCase();

  /// SAM の F 値（176 バイト）。PwdLastSet は +0x18 の 8 バイト。
  List<int> samF({required bool pwdSet}) {
    final f = List<int>.filled(176, 0);
    if (pwdSet) f[0x18] = 0x40;
    return f;
  }

  /// SAM の V 値。名前は +0xCC 起点、オフセット/長は +0x0C/+0x10。
  List<int> samV(String name) {
    final units = name.codeUnits;
    final v = List<int>.filled(0xCC + units.length * 2, 0);
    void put32(int at, int x) {
      for (var i = 0; i < 4; i++) {
        v[at + i] = (x >> (8 * i)) & 0xFF;
      }
    }

    put32(0x0C, 0);
    put32(0x10, units.length * 2);
    for (var i = 0; i < units.length; i++) {
      v[0xCC + i * 2] = units[i] & 0xFF;
      v[0xCC + i * 2 + 1] = (units[i] >> 8) & 0xFF;
    }
    return v;
  }

  Future<void> writeSamFile() =>
      File(join(winDir, r'Windows\System32\config\SAM')).writeAsBytes([4, 5]);

  /// [prefix] が 'SAM\\' のときは、全体が SAM キーの下に入れ子になった
  /// ハイブ（この端末実機の SAM）と同じ構造にする。
  _RegRunner samRunner({required bool haruPwdSet, String prefix = ''}) =>
      _RegRunner(
        values: {
          '$samMount\\${prefix}Domains\\Account\\Users\\000003E8': {
            'F': ['REG_BINARY', hexOf(samF(pwdSet: haruPwdSet))],
            'V': ['REG_BINARY', hexOf(samV('haru'))],
          },
          // ビルトイン Administrator (RID 500) は PwdLastSet=0 でも対象外。
          '$samMount\\${prefix}Domains\\Account\\Users\\000001F4': {
            'F': ['REG_BINARY', hexOf(samF(pwdSet: false))],
            'V': ['REG_BINARY', hexOf(samV('Administrator'))],
          },
        },
        subkeyMap: {
          '$samMount\\${prefix}Domains\\Account\\Users': ['000001F4', '000003E8'],
        },
      );

  test('壊れたイメージ: 全項目が検出される', () async {
    final rep = await shooter(brokenRunner()).diagnose();
    expect(
        byId(rep, IssueId.generalizationState).status, FindingStatus.detected);
    expect(byId(rep, IssueId.oobeIncomplete).status, FindingStatus.detected);
    expect(byId(rep, IssueId.qcTreeStart).status, FindingStatus.detected);
    expect(byId(rep, IssueId.qci2cStart).status, FindingStatus.detected);
    expect(
        byId(rep, IssueId.subsystemConfigFlags).status, FindingStatus.detected);
    expect(
        byId(rep, IssueId.processorIdleDisable).status, FindingStatus.detected);
    expect(byId(rep, IssueId.gpuConfigFlags).status, FindingStatus.detected);
    expect(byId(rep, IssueId.bcdSettings).status, FindingStatus.detected);
    expect(rep.notes.any((n) => n.contains('ft3680.log なし')), isTrue);
  });

  test('修復: 全項目が ok になり、ハイブのバックアップが作られる', () async {
    final runner = brokenRunner();
    final progress = <String>[];
    final rep = await shooter(runner).applyFixes(
      {
        IssueId.generalizationState,
        IssueId.oobeIncomplete,
        IssueId.qcTreeStart,
        IssueId.qci2cStart,
        IssueId.subsystemConfigFlags,
        IssueId.processorIdleDisable,
        IssueId.gpuConfigFlags,
        IssueId.bcdSettings,
      },
      onProgress: progress.add,
    );
    for (final id in [
      IssueId.generalizationState,
      IssueId.oobeIncomplete,
      IssueId.qcTreeStart,
      IssueId.qci2cStart,
      IssueId.subsystemConfigFlags,
      IssueId.processorIdleDisable,
      IssueId.gpuConfigFlags,
      IssueId.bcdSettings,
    ]) {
      expect(byId(rep, id).status, FindingStatus.ok, reason: id);
    }
    expect(progress.any((m) => m.contains('バックアップ')), isTrue);
    final backups = await Directory(join(winDir, r'Windows\System32\config'))
        .list()
        .where((e) => e.path.contains('.bak-'))
        .length;
    expect(backups, 1);
    // BCD も編集前にバックアップされる（H2）。
    final bcdBackups = await Directory(join(espDir, r'EFI\Microsoft\Boot'))
        .list()
        .where((e) => e.path.contains('.bak-'))
        .length;
    expect(bcdBackups, 1);
    // サブシステムは全て 1（無効化）。旧 finalize の「Audio DSP は 0」は
    // 現在の実態と逆（有効化は起動時 BugCheck 0x0A）なので 1 になる。
    expect(
        runner.values[
                '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1E\\2&daba3ff&0']![
            'ConfigFlags']![1],
        '1');
    expect(
        runner.values[
                '$mount\\ControlSet001\\Enum\\ACPI\\QCOM0A1B\\2&daba3ff&0']![
            'ConfigFlags']![1],
        '1');
    // QcTrEE は 3（手動開始）へ。旧修復の 4（無効）ではない。
    expect(
        runner.values['$mount\\ControlSet001\\Services\\QcTrEE']!['Start']![1],
        '3');
    // IDLEDISABLE は交流・直流とも 0、GPU は ConfigFlags=1。
    final idle = runner.values[
        '$mount\\ControlSet001\\Control\\Power\\User\\PowerSchemes\\381b4222-f694-41f0-9685-ff5bb260df2e\\54533251-82be-4824-96c1-47b60b740d00\\5d76a2ca-e8c0-402f-a133-2158492d58ad']!;
    expect(idle['ACSettingIndex']![1], '0');
    expect(idle['DCSettingIndex']![1], '0');
    expect(
        runner.values[
                '$mount\\ControlSet001\\Enum\\ACPI\\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118\\0']![
            'ConfigFlags']![1],
        '1');
    // BCD の debug も No になっている。
    expect(runner.bcdDebug, isFalse);
  });

  test('QcTrEE: Start=3 は正常、Start=4 は検出され 3 へ直る', () async {
    _RegRunner treeRunner(String start) => _RegRunner(
          values: {
            '$mount\\ControlSet001\\Services\\QcTrEE': {
              'Start': ['REG_DWORD', start],
            },
          },
          subkeyMap: const {},
        );
    var rep = await shooter(treeRunner('3')).diagnose();
    expect(byId(rep, IssueId.qcTreeStart).status, FindingStatus.ok);

    final runner = treeRunner('4');
    rep = await shooter(runner).diagnose();
    expect(byId(rep, IssueId.qcTreeStart).status, FindingStatus.detected);
    rep = await shooter(runner).applyFixes(
      {IssueId.qcTreeStart},
      onProgress: (_) {},
    );
    expect(byId(rep, IssueId.qcTreeStart).status, FindingStatus.ok);
    expect(
        runner.values['$mount\\ControlSet001\\Services\\QcTrEE']!['Start']![1],
        '3');
  });

  test('修復は検出項目だけ: 存在しないサービスへ幽霊キーを作らない', () async {
    final runner = _RegRunner(
      values: {
        '$mount\\Setup\\Status\\SysprepStatus': {
          'GeneralizationState': ['REG_DWORD', '7'],
        },
        '$mount\\Setup': {
          'SystemSetupInProgress': ['REG_DWORD', '0'],
        },
        '$mount\\Setup\\Status\\ChildCompletion': {
          'setup.exe': ['REG_DWORD', '3'],
        },
      },
      subkeyMap: const {},
    );
    await shooter(runner).applyFixes(
      {IssueId.qcTreeStart, IssueId.qci2cStart},
      onProgress: (_) {},
    );
    expect(runner.values.containsKey('$mount\\ControlSet001\\Services\\QcTrEE'),
        isFalse);
    expect(runner.values.containsKey('$mount\\ControlSet001\\Services\\qci2c'),
        isFalse);
    expect(runner.calls.any((c) => c.startsWith('reg add')), isFalse);
  });

  test('健全なイメージ: ok と対象外が並ぶ', () async {
    final runner = _RegRunner(
      values: {
        '$mount\\Setup\\Status\\SysprepStatus': {
          'GeneralizationState': ['REG_DWORD', '7'],
        },
        '$mount\\Setup': {
          'SystemSetupInProgress': ['REG_DWORD', '0'],
        },
        '$mount\\Setup\\Status\\ChildCompletion': {
          'setup.exe': ['REG_DWORD', '3'],
        },
        '$mount\\ControlSet001\\Services\\qci2c': {
          'Start': ['REG_DWORD', '4'],
        },
        '$mount\\ControlSet001\\Control\\Power\\User\\PowerSchemes\\381b4222-f694-41f0-9685-ff5bb260df2e\\54533251-82be-4824-96c1-47b60b740d00\\5d76a2ca-e8c0-402f-a133-2158492d58ad':
            {
          'ACSettingIndex': ['REG_DWORD', '0'],
          'DCSettingIndex': ['REG_DWORD', '0'],
        },
      },
      subkeyMap: const {},
    );
    runner.bcdRecoveryOff = true;
    runner.bcdIgnoreFailures = true;
    runner.bcdDebug = false;
    final rep = await shooter(runner).diagnose();
    expect(byId(rep, IssueId.generalizationState).status, FindingStatus.ok);
    expect(byId(rep, IssueId.oobeIncomplete).status, FindingStatus.ok);
    expect(byId(rep, IssueId.qcTreeStart).status, FindingStatus.notApplicable);
    expect(byId(rep, IssueId.qci2cStart).status, FindingStatus.ok);
    expect(byId(rep, IssueId.subsystemConfigFlags).status,
        FindingStatus.notApplicable);
    expect(byId(rep, IssueId.processorIdleDisable).status, FindingStatus.ok);
    expect(
        byId(rep, IssueId.gpuConfigFlags).status, FindingStatus.notApplicable);
    expect(byId(rep, IssueId.bcdSettings).status, FindingStatus.ok);
  });

  test('OOBE: DESIGN 条件を満たさない組み合わせは detected にしない', () async {
    // SystemSetupInProgress=0 で setup.exe!=3: 文書化されたループではない。
    final notLooping = _RegRunner(
      values: {
        '$mount\\Setup': {
          'SystemSetupInProgress': ['REG_DWORD', '0'],
        },
        '$mount\\Setup\\Status\\ChildCompletion': {
          'setup.exe': ['REG_DWORD', '1'],
        },
      },
      subkeyMap: const {},
    );
    var rep = await shooter(notLooping).diagnose();
    expect(byId(rep, IssueId.oobeIncomplete).status, FindingStatus.unknown);
    expect(byId(rep, IssueId.oobeIncomplete).fixable, isFalse);

    // 進行中=1 だが ChildCompletion が読めない（部分読み）: unknown。
    final partial = _RegRunner(
      values: {
        '$mount\\Setup': {
          'SystemSetupInProgress': ['REG_DWORD', '1'],
        },
      },
      subkeyMap: const {},
    );
    rep = await shooter(partial).diagnose();
    expect(byId(rep, IssueId.oobeIncomplete).status, FindingStatus.unknown);
    expect(byId(rep, IssueId.oobeIncomplete).fixable, isFalse);
  });

  test('BCD: {default} が別のボリュームを指す場合は修復しない', () async {
    final runner = brokenRunner()..bcdDevice = 'partition=Z:';
    final rep = await shooter(runner).diagnose();
    expect(byId(rep, IssueId.bcdSettings).status, FindingStatus.unknown);
    expect(byId(rep, IssueId.bcdSettings).fixable, isFalse);

    await shooter(runner).applyFixes(
      {IssueId.bcdSettings},
      onProgress: (_) {},
    );
    // 向きが違うストアへは書き込まないし、バックアップも作らない。
    expect(
        runner.calls.any((c) => c.startsWith('bcdedit') && c.contains('/set')),
        isFalse);
    final bcdBackups = await Directory(join(espDir, r'EFI\Microsoft\Boot'))
        .list()
        .where((e) => e.path.contains('.bak-'))
        .length;
    expect(bcdBackups, 0);
  });

  test('BCD: 毒値が残っていると検出され、修復で削除される', () async {
    final runner = brokenRunner()
      ..bcdRecoveryOff = true
      ..bcdIgnoreFailures = true;
    runner.bcdToxic.addAll(['isolatedcontext', 'flightsigning']);
    var rep = await shooter(runner).diagnose();
    expect(byId(rep, IssueId.bcdSettings).status, FindingStatus.detected);
    expect(byId(rep, IssueId.bcdSettings).detail, contains('isolatedcontext'));

    rep = await shooter(runner).applyFixes(
      {IssueId.bcdSettings},
      onProgress: (_) {},
    );
    expect(byId(rep, IssueId.bcdSettings).status, FindingStatus.ok);
    expect(runner.bcdToxic, isEmpty);
    expect(
        runner.calls
            .any((c) => c.contains('/deletevalue {default} isolatedcontext')),
        isTrue);
  });

  test('SAM: PwdLastSet=0 の通常ユーザーを検出する（ビルトインは対象外）', () async {
    await writeSamFile();
    final rep = await shooter(samRunner(haruPwdSet: false)).diagnose();
    final f = byId(rep, IssueId.pwdLastSet);
    expect(f.status, FindingStatus.detected);
    expect(f.detail, contains('haru'));
    expect(f.detail, isNot(contains('Administrator')));
  });

  test('SAM: 修復で PwdLastSet が書かれ、SAM のバックアップが作られる', () async {
    await writeSamFile();
    final runner = samRunner(haruPwdSet: false);
    final rep = await shooter(runner).applyFixes(
      {IssueId.pwdLastSet},
      onProgress: (_) {},
    );
    expect(byId(rep, IssueId.pwdLastSet).status, FindingStatus.ok);
    final fHex =
        runner.values['$samMount\\Domains\\Account\\Users\\000003E8']!['F']![1];
    // +0x18..0x1F（hex 文字列では 48..64 文字目）が非ゼロになっている。
    expect(fHex.substring(0x18 * 2, 0x20 * 2), isNot('0000000000000000'));
    // ビルトインの F は変更されていない。
    final adminHex =
        runner.values['$samMount\\Domains\\Account\\Users\\000001F4']!['F']![1];
    expect(adminHex.substring(0x18 * 2, 0x20 * 2), '0000000000000000');
    final samBackups = await Directory(join(winDir, r'Windows\System32\config'))
        .list()
        .where((e) => e.path.contains('SAM.bak-'))
        .length;
    expect(samBackups, 1);
  });

  test('SAM（入れ子構造）: PwdLastSet=0 の通常ユーザーを検出する', () async {
    await writeSamFile();
    final rep =
        await shooter(samRunner(haruPwdSet: false, prefix: 'SAM\\')).diagnose();
    final f = byId(rep, IssueId.pwdLastSet);
    expect(f.status, FindingStatus.detected);
    expect(f.detail, contains('haru'));
    expect(f.detail, isNot(contains('Administrator')));
  });

  test('SAM（入れ子構造）: 修復で PwdLastSet が書かれる', () async {
    await writeSamFile();
    final runner = samRunner(haruPwdSet: false, prefix: 'SAM\\');
    final rep = await shooter(runner).applyFixes(
      {IssueId.pwdLastSet},
      onProgress: (_) {},
    );
    expect(byId(rep, IssueId.pwdLastSet).status, FindingStatus.ok);
    final fHex = runner
        .values['$samMount\\SAM\\Domains\\Account\\Users\\000003E8']!['F']![1];
    expect(fHex.substring(0x18 * 2, 0x20 * 2), isNot('0000000000000000'));
  });

  test('SAM: 全ユーザー設定済みなら ok', () async {
    await writeSamFile();
    final rep = await shooter(samRunner(haruPwdSet: true)).diagnose();
    expect(byId(rep, IssueId.pwdLastSet).status, FindingStatus.ok);
  });

  test('SAM ファイルが無いイメージでは PwdLastSet 項目自体が出ない', () async {
    final rep = await shooter(brokenRunner()).diagnose();
    expect(rep.findings.any((f) => f.id == IssueId.pwdLastSet), isFalse);
  });
}
