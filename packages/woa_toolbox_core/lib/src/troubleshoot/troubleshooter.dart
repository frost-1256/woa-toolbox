import 'dart:io';
import 'dart:typed_data';

import '../device/command_runner.dart';
import 'offline_hive.dart';

enum FindingStatus { detected, ok, notApplicable, unknown }

class Finding {
  const Finding({
    required this.id,
    required this.title,
    required this.status,
    required this.detail,
    required this.fixable,
  });

  final String id;
  final String title;
  final FindingStatus status;
  final String detail;

  /// 検出時にオフライン修復が可能か。
  final bool fixable;
}

class TroubleshootReport {
  const TroubleshootReport({required this.findings, required this.notes});

  final List<Finding> findings;

  /// ログ類から得た診断メモ（修復対象ではない情報）。
  final List<String> notes;
}

/// 既知問題の ID（DESIGN.md §12 のライブラリ）。
abstract final class IssueId {
  static const generalizationState = 'generalization_state_6';
  static const oobeIncomplete = 'oobe_incomplete';
  static const qcTreeStart = 'qctree_start';
  static const qci2cStart = 'qci2c_start';
  static const subsystemConfigFlags = 'subsystem_configflags';
  static const bcdSettings = 'bcd_settings';
  static const pwdLastSet = 'pwd_last_set';
}

/// Gadget で見えている Windows インストールをオフライン診断し、
/// 既知問題を修復する（DESIGN.md §12）。Windows ホスト専用（reg.exe 依存）。
class Troubleshooter {
  Troubleshooter({
    required this.runner,
    required this.winDir,
    required this.espDir,
    this.winPartition,
    bool? hostIsWindows,
  }) : hostIsWindows = hostIsWindows ?? Platform.isWindows;

  final CommandRunner runner;

  /// win ボリュームのルート（例: `R:\`）。
  final String winDir;

  /// esp ボリュームのルート（例: `E:\`）。
  final String espDir;

  /// BCD の device 照合に使う win ボリューム表記（例: `R:`）。
  /// null なら [winDir] からドライブレターを推定する（推定できない
  /// 環境では device 照合を省略し、path のみで検証する）。
  final String? winPartition;

  final bool hostIsWindows;

  /// {default} が指すべき win ボリュームのドライブレター（例: `R:`）。
  String? get _winLetter {
    final src = winPartition ?? winDir;
    final m = RegExp(r'^([A-Za-z]:)').firstMatch(src);
    return m?.group(1)?.toUpperCase();
  }

  static String _join(String base, List<String> parts) {
    var b = base;
    if (!b.endsWith(Platform.pathSeparator)) b += Platform.pathSeparator;
    return b + parts.join(Platform.pathSeparator);
  }

  String get _hiveFile =>
      _join(winDir, ['Windows', 'System32', 'config', 'SYSTEM']);

  String get _samFile =>
      _join(winDir, ['Windows', 'System32', 'config', 'SAM']);

  String get _bcdFile => _join(espDir, ['EFI', 'Microsoft', 'Boot', 'BCD']);

  OfflineHive _hive() => OfflineHive(runner: runner, hiveFile: _hiveFile);

  OfflineHive _samHive() => OfflineHive(
      runner: runner, hiveFile: _samFile, mountName: 'WOA_OFF_SAM');

  void _precondition() {
    if (!hostIsWindows) {
      throw StateError('トラブルシューティングは Windows 上でのみ動作します（reg.exe 依存）');
    }
    if (!File(_hiveFile).existsSync()) {
      throw StateError('SYSTEM ハイブが見つかりません: $_hiveFile');
    }
  }

  // ---- 診断（読み取り専用） ----

  Future<List<Finding>> _diagnoseWithHive(OfflineHive hive) async {
    return <Finding>[
      await _checkGeneralization(hive),
      await _checkOobe(hive),
      await _checkServiceStart(hive, IssueId.qcTreeStart, 'QcTrEE',
          'QcTrEE の Start（0=ブート開始は spacewar では早期ブートで落ちる）'),
      await _checkServiceStart(hive, IssueId.qci2cStart, 'qci2c',
          'qci2c の Start（4 以外は WHEA 0x124 のリスク）'),
      await _checkSubsystemConfigFlags(hive),
    ];
  }

  Future<TroubleshootReport> diagnose() async {
    _precondition();
    final hive = _hive();
    final findings = await hive.session(() => _diagnoseWithHive(hive));
    if (await File(_samFile).exists()) {
      final sam = _samHive();
      findings.add(await sam.session(() => _checkPwdLastSet(sam)));
    }
    findings.add(await _checkBcd());
    return TroubleshootReport(findings: findings, notes: await _logNotes());
  }

  /// SAM の各ユーザー（RID 1000 以降）の F 値 +0x18（PwdLastSet）が
  /// ゼロだと、初回サインインでパスワード変更を強制され、unattend の
  /// AutoAdminLogon が止まる（実機で実証済み）。chntpw のクリアでは
  /// 直らない（時刻を打たないため）ので、現在時刻の FILETIME を書く。
  Future<Finding> _checkPwdLastSet(OfflineHive sam) async {
    const title = 'パスワード設定時刻（PwdLastSet）';
    final affected = await _pwdLastSetZeroUsers(sam);
    if (affected == null) {
      return const Finding(
        id: IssueId.pwdLastSet,
        title: title,
        status: FindingStatus.unknown,
        detail: 'SAM のユーザー情報を読めませんでした',
        fixable: false,
      );
    }
    if (affected.isEmpty) {
      return const Finding(
        id: IssueId.pwdLastSet,
        title: title,
        status: FindingStatus.ok,
        detail: 'PwdLastSet は全ユーザー設定済みです',
        fixable: false,
      );
    }
    return Finding(
      id: IssueId.pwdLastSet,
      title: title,
      status: FindingStatus.detected,
      detail:
          'PwdLastSet=0 のユーザー: ${affected.join(', ')}（初回サインインでパスワード変更を強制されます）',
      fixable: true,
    );
  }

  /// PwdLastSet がゼロの通常ユーザー名一覧。SAM が読めない場合は null。
  Future<List<String>?> _pwdLastSetZeroUsers(OfflineHive sam) async {
    final rids = await sam.subkeys(r'Domains\Account\Users');
    final affected = <String>[];
    var parsed = 0;
    for (final rid in rids) {
      final ridValue = int.tryParse(rid, radix: 16);
      if (ridValue == null || ridValue < 0x3E8) continue;
      final f = await sam
          .queryBinary('Domains\\Account\\Users\\$rid', 'F');
      if (f == null || f.length < 0x20) continue;
      parsed++;
      final isZero = f.sublist(0x18, 0x20).every((b) => b == 0);
      if (isZero) affected.add(await _samUserName(sam, rid) ?? 'RID $rid');
    }
    return parsed == 0 ? null : affected;
  }

  /// SAM の V 値からユーザー名を読む（+0x0C: 名前オフセット（+0xCC 起点）、
  /// +0x10: 名前長（バイト）、本体は UTF-16LE）。読めない場合は null。
  Future<String?> _samUserName(OfflineHive sam, String rid) async {
    final v = await sam.queryBinary('Domains\\Account\\Users\\$rid', 'V');
    if (v == null || v.length < 0x14) return null;
    int u32(int at) =>
        v[at] | (v[at + 1] << 8) | (v[at + 2] << 16) | (v[at + 3] << 24);
    final nameOff = u32(0x0C);
    final nameLen = u32(0x10);
    final start = 0xCC + nameOff;
    if (nameLen == 0 || start + nameLen > v.length) return null;
    final units = <int>[];
    for (var i = 0; i + 1 < nameLen; i += 2) {
      units.add(v[start + i] | (v[start + i + 1] << 8));
    }
    return String.fromCharCodes(units);
  }

  Future<void> _fixPwdLastSet(OfflineHive sam) async {
    final rids = await sam.subkeys(r'Domains\Account\Users');
    // FILETIME: 1601-01-01 起点の 100 ナノ秒単位。
    final filetime =
        (DateTime.now().toUtc().millisecondsSinceEpoch + 11644473600000) *
            10000;
    for (final rid in rids) {
      final ridValue = int.tryParse(rid, radix: 16);
      if (ridValue == null || ridValue < 0x3E8) continue;
      final key = 'Domains\\Account\\Users\\$rid';
      final f = await sam.queryBinary(key, 'F');
      if (f == null || f.length < 0x20) continue;
      if (!f.sublist(0x18, 0x20).every((b) => b == 0)) continue;
      final patched = [...f];
      for (var i = 0; i < 8; i++) {
        patched[0x18 + i] = (filetime >> (8 * i)) & 0xFF;
      }
      await sam.setBinaryVerified(key, 'F', patched);
    }
  }

  Future<Finding> _checkGeneralization(OfflineHive hive) async {
    const title = 'Sysprep 一般化状態（GeneralizationState）';
    final v = await hive.queryDword(
        r'Setup\Status\SysprepStatus', 'GeneralizationState');
    if (v == null) {
      return const Finding(
        id: IssueId.generalizationState,
        title: title,
        status: FindingStatus.unknown,
        detail: r'SysprepStatus\GeneralizationState が読めませんでした',
        fixable: false,
      );
    }
    if (v == 6) {
      return Finding(
        id: IssueId.generalizationState,
        title: title,
        status: FindingStatus.detected,
        detail: 'GeneralizationState=6 のため windeploy が invalid state で失敗します',
        fixable: true,
      );
    }
    return Finding(
      id: IssueId.generalizationState,
      title: title,
      status: v == 7 ? FindingStatus.ok : FindingStatus.unknown,
      detail: 'GeneralizationState=$v',
      fixable: false,
    );
  }

  Future<Finding> _checkOobe(OfflineHive hive) async {
    const title = 'OOBE 完了状態（ChildCompletion）';
    final inProgress = await hive.queryDword('Setup', 'SystemSetupInProgress');
    final child =
        await hive.queryDword(r'Setup\Status\ChildCompletion', 'setup.exe');
    // DESIGN §12-3 の条件どおりに検出する:
    // SystemSetupInProgress=1 かつ ChildCompletion\setup.exe≠3 のときだけ
    // 「予期せず再起動しました」ループとみなす。どちらかの値が読めない
    // （null）場合は部分読みとして detected にせず unknown にする
    // （未ブートの新品イメージや一時的な読み取り失敗を誤検出しない）。
    if (inProgress == 1 && child != null && child != 3) {
      return Finding(
        id: IssueId.oobeIncomplete,
        title: title,
        status: FindingStatus.detected,
        detail:
            'SystemSetupInProgress=$inProgress / ChildCompletion setup.exe=$child のため「予期せず再起動しました」ダイアログで止まります。修復すると OOBE 完了扱いになりますが、ローカルアカウントが未作成の場合があります',
        fixable: true,
      );
    }
    if (child == 3 && inProgress == 0) {
      return const Finding(
        id: IssueId.oobeIncomplete,
        title: title,
        status: FindingStatus.ok,
        detail: 'OOBE は完了しています',
        fixable: false,
      );
    }
    return Finding(
      id: IssueId.oobeIncomplete,
      title: title,
      status: FindingStatus.unknown,
      detail:
          'SystemSetupInProgress=$inProgress / ChildCompletion setup.exe=$child: DESIGN §12-3 の検出条件（進行中=1 かつ setup.exe≠3）を満たさないため判定できません',
      fixable: false,
    );
  }

  Future<Finding> _checkServiceStart(
      OfflineHive hive, String id, String service, String title) async {
    final v =
        await hive.queryDword('ControlSet001\\Services\\$service', 'Start');
    if (v == null) {
      return Finding(
        id: id,
        title: title,
        status: FindingStatus.notApplicable,
        detail: 'サービス $service が存在しません（未注入）',
        fixable: false,
      );
    }
    if (v == 4) {
      return Finding(
        id: id,
        title: title,
        status: FindingStatus.ok,
        detail: '$service の Start=4（無効）です',
        fixable: false,
      );
    }
    return Finding(
      id: id,
      title: title,
      status: FindingStatus.detected,
      detail: '$service の Start=$v です',
      fixable: true,
    );
  }

  /// finalize_config 相当: QSM=QCOM0A1E は ConfigFlags=1（無効化）が正。
  static const _subsys = <String, int>{
    'QCOM0A1E': 1, // QSM
    'QCOM0A1B': 0, // ADSP
    'QCOM0A1C': 0, // AMSS
    'QCOM0AB0': 0, // NSP0
  };

  Future<List<String>> _instances(OfflineHive hive, String devId) =>
      hive.subkeys('ControlSet001\\Enum\\ACPI\\$devId');

  Future<Finding> _checkSubsystemConfigFlags(OfflineHive hive) async {
    const title = 'サブシステム ConfigFlags（QSM のタッチ電源毒）';
    final qsmInstances = await _instances(hive, 'QCOM0A1E');
    if (qsmInstances.isEmpty) {
      return const Finding(
        id: IssueId.subsystemConfigFlags,
        title: title,
        status: FindingStatus.notApplicable,
        detail: 'Enum に QSM (QCOM0A1E) がありません（未ブートのイメージでは対象外）',
        fixable: false,
      );
    }
    final flags = await hive.queryDword(
        'ControlSet001\\Enum\\ACPI\\QCOM0A1E\\${qsmInstances.first}',
        'ConfigFlags');
    if (flags == 1) {
      return const Finding(
        id: IssueId.subsystemConfigFlags,
        title: title,
        status: FindingStatus.ok,
        detail: 'QSM の ConfigFlags=1（無効化済み）です',
        fixable: false,
      );
    }
    return Finding(
      id: IssueId.subsystemConfigFlags,
      title: title,
      status: FindingStatus.detected,
      detail:
          'QSM の ConfigFlags=$flags です。QSM が有効だとサブシステム起動時の電源再計算でタッチのレールが落ちます',
      fixable: true,
    );
  }

  /// ホストテンプレート由来で混入すると初回ブートを止めうる BCD 値
  /// （実機の最小構成で削除が検証済み）。
  static const bcdToxicValues = [
    'isolatedcontext',
    'flightsigning',
    'allowedinmemorysettings',
  ];

  Future<Finding> _checkBcd() async {
    const title = 'BCD 設定（recoveryenabled / bootstatuspolicy / 毒値）';
    if (!await File(_bcdFile).exists()) {
      return const Finding(
        id: IssueId.bcdSettings,
        title: title,
        status: FindingStatus.notApplicable,
        detail: 'ESP に BCD がありません',
        fixable: false,
      );
    }
    final r =
        await runner.run('bcdedit', ['/store', _bcdFile, '/enum', '{default}']);
    if (!r.ok) {
      return const Finding(
        id: IssueId.bcdSettings,
        title: title,
        status: FindingStatus.unknown,
        detail: 'BCD を列挙できませんでした',
        fixable: false,
      );
    }
    final out = r.stdoutText;
    // {default} が選択中の win ボリュームの Windows ローダーであることを
    // 先に検証する。複数エントリのストアや既定が別のローダーを指す
    // ストアでは、無関係なオブジェクトを書き換えないよう detected に
    // せず unknown とする（H2）。
    final pathMatch =
        RegExp(r'^\s*path\s+(\S+)', multiLine: true).firstMatch(out);
    final deviceMatch =
        RegExp(r'^\s*device\s+partition=([A-Za-z]:)', multiLine: true)
            .firstMatch(out);
    final loaderPath = pathMatch?.group(1);
    final deviceLetter = deviceMatch?.group(1)?.toUpperCase();
    final expectedLetter = _winLetter;
    final pathOk = loaderPath != null &&
        loaderPath.toLowerCase() == r'\windows\system32\winload.efi';
    final deviceOk = expectedLetter == null ||
        (deviceLetter != null && deviceLetter == expectedLetter);
    if (!pathOk || !deviceOk) {
      return Finding(
        id: IssueId.bcdSettings,
        title: title,
        status: FindingStatus.unknown,
        detail:
            '既定のブートエントリが対象の Windows を指していません（path=$loaderPath / device=${deviceLetter ?? '不明'} / 期待 device=$expectedLetter）。安全のため BCD 修復は行いません',
        fixable: false,
      );
    }
    final recoveryOff =
        RegExp(r'recoveryenabled\s+No', caseSensitive: false).hasMatch(out);
    final ignoreFailures =
        RegExp(r'bootstatuspolicy\s+IgnoreAllFailures', caseSensitive: false)
            .hasMatch(out);
    final toxicPresent = bcdToxicValues
        .where((name) =>
            RegExp('^\\s*$name\\s', multiLine: true, caseSensitive: false)
                .hasMatch(out))
        .toList();
    if (recoveryOff && ignoreFailures && toxicPresent.isEmpty) {
      return const Finding(
        id: IssueId.bcdSettings,
        title: title,
        status: FindingStatus.ok,
        detail:
            'recoveryenabled=No / bootstatuspolicy=IgnoreAllFailures / 毒値なし です',
        fixable: false,
      );
    }
    return Finding(
      id: IssueId.bcdSettings,
      title: title,
      status: FindingStatus.detected,
      detail:
          'recoveryenabled=${recoveryOff ? 'No' : 'Yes/未設定'} / bootstatuspolicy=${ignoreFailures ? 'IgnoreAllFailures' : '未設定（失敗時に WinRE へ落ちます）'} / 毒値=${toxicPresent.isEmpty ? 'なし' : toxicPresent.join(', ')}',
      fixable: true,
    );
  }

  Future<List<String>> _logNotes() async {
    final notes = <String>[];
    final ft = File(_join(winDir, ['ft3680.log']));
    if (await ft.exists()) {
      final text = await ft.readAsString().catchError((_) => '');
      final mode =
          text.toLowerCase().contains('spb') ? 'SPB' : 'ビットバン（または判定不能）';
      notes.add('ft3680.log あり: タッチドライバは起動実績あり。転送方式の痕跡: $mode');
    } else {
      notes.add('ft3680.log なし: タッチドライバはまだ一度も起動していません');
    }
    final setupErr =
        File(_join(winDir, ['Windows', 'Panther', 'setuperr.log']));
    if (await setupErr.exists()) {
      final bytes = await setupErr.readAsBytes();
      if (bytes.isNotEmpty) {
        final text = _decodeWindowsLog(bytes);
        final lines = text
            .split('\n')
            .map((l) => l.trim())
            .where((l) => l.isNotEmpty)
            .toList();
        final firstError = lines.isEmpty ? null : lines.first;
        notes.add(
            'Panther setuperr.log に記録あり（${bytes.length} バイト）${firstError == null ? '' : ': $firstError'}');
      }
    }
    return notes;
  }

  /// Panther ログは UTF-16LE（BOM 付きが多い）。素朴に判定してデコードする。
  static String _decodeWindowsLog(Uint8List bytes) {
    final isUtf16 = bytes.length >= 2 &&
        ((bytes[0] == 0xFF && bytes[1] == 0xFE) ||
            (bytes.length >= 4 && bytes[1] == 0 && bytes[3] == 0));
    if (!isUtf16) {
      return String.fromCharCodes(bytes);
    }
    final units = <int>[];
    for (var i = 0; i + 1 < bytes.length; i += 2) {
      units.add(bytes[i] | (bytes[i + 1] << 8));
    }
    return String.fromCharCodes(units);
  }

  // ---- 修復（書き込み。ハイブは事前バックアップ＋読み戻し検証） ----

  /// 指定した問題 ID の修復を適用し、適用後の診断結果を返す。
  /// 適用は同一セッション内の診断で「検出」になった項目だけに行う
  /// （存在しないサービス等へ reg add で幽霊キーを作らないため）。
  Future<TroubleshootReport> applyFixes(
    Set<String> ids, {
    required void Function(String message) onProgress,
  }) async {
    _precondition();
    final hive = _hive();
    final needsHive =
        ids.any((i) => i != IssueId.bcdSettings && i != IssueId.pwdLastSet);
    if (needsHive) {
      final backupPath = await hive.backup();
      onProgress('SYSTEM ハイブをバックアップしました: $backupPath');
      await hive.session(() async {
        final detected = (await _diagnoseWithHive(hive))
            .where((f) => f.status == FindingStatus.detected)
            .map((f) => f.id)
            .toSet();
        for (final id in ids.where(detected.contains)) {
          switch (id) {
            case IssueId.generalizationState:
              await hive.setDwordVerified(
                  r'Setup\Status\SysprepStatus', 'GeneralizationState', 7);
              await hive.setDwordVerified(
                  r'Setup\Status\SysprepStatus', 'CleanupState', 2);
              onProgress('GeneralizationState=7 / CleanupState=2 に修正しました');
            case IssueId.oobeIncomplete:
              await hive.setDwordVerified(
                  r'Setup\Status\ChildCompletion', 'setup.exe', 3);
              await hive.setDwordVerified('Setup', 'SystemSetupInProgress', 0);
              await hive.setDwordVerified('Setup', 'SetupType', 0);
              await hive.setStringVerified('Setup', 'CmdLine', '');
              onProgress('OOBE を完了扱いにしました（ChildCompletion=3）');
            case IssueId.qcTreeStart:
              await hive.setDwordVerified(
                  r'ControlSet001\Services\QcTrEE', 'Start', 4);
              onProgress('QcTrEE の Start を 4 にしました');
            case IssueId.qci2cStart:
              await hive.setDwordVerified(
                  r'ControlSet001\Services\qci2c', 'Start', 4);
              onProgress('qci2c の Start を 4 にしました');
            case IssueId.subsystemConfigFlags:
              await _fixSubsystemConfigFlags(hive);
              onProgress('サブシステム ConfigFlags を finalize 相当にしました');
          }
        }
      });
    }
    if (ids.contains(IssueId.pwdLastSet) && await File(_samFile).exists()) {
      final sam = _samHive();
      final backupPath = await sam.backup();
      onProgress('SAM ハイブをバックアップしました: $backupPath');
      await sam.session(() async {
        final f = await _checkPwdLastSet(sam);
        if (f.status == FindingStatus.detected) {
          await _fixPwdLastSet(sam);
          onProgress('PwdLastSet を現在時刻に修正しました');
        }
      });
    }
    if (ids.contains(IssueId.bcdSettings)) {
      final bcd = await _checkBcd();
      if (bcd.status == FindingStatus.detected) {
        // ハイブ側と同様、編集前にストアをファイルごと退避する（H2）。
        final backupPath =
            '$_bcdFile.bak-${DateTime.now().millisecondsSinceEpoch}';
        await File(_bcdFile).copy(backupPath);
        onProgress('BCD をバックアップしました: $backupPath');
        await _fixBcd();
        onProgress('BCD の recoveryenabled / bootstatuspolicy / 毒値を修正しました');
      }
    }
    return diagnose();
  }

  Future<void> _fixSubsystemConfigFlags(OfflineHive hive) async {
    for (final entry in _subsys.entries) {
      final instances = await _instances(hive, entry.key);
      for (final inst in instances) {
        await hive.setDwordVerified(
          'ControlSet001\\Enum\\ACPI\\${entry.key}\\$inst',
          'ConfigFlags',
          entry.value,
        );
      }
    }
  }

  Future<void> _fixBcd() async {
    Future<void> setBcd(String name, String value) async {
      final r = await runner.run(
          'bcdedit', ['/store', _bcdFile, '/set', '{default}', name, value]);
      if (!r.ok) {
        throw StateError('BCD の $name 設定に失敗しました: ${r.stderrText}');
      }
    }

    await setBcd('recoveryenabled', 'No');
    await setBcd('bootstatuspolicy', 'IgnoreAllFailures');
    // 毒値は存在する場合だけ落とす（無い場合のエラーは正常系として無視）。
    for (final name in bcdToxicValues) {
      await runner
          .run('bcdedit', ['/store', _bcdFile, '/deletevalue', '{default}', name]);
    }
    // 書き込み後の読み戻し検証: 再度列挙して detected のままなら失敗扱い
    // （UI の表示どおり「各値は書き込み後に読み戻して検証」する）。
    final after = await _checkBcd();
    if (after.status == FindingStatus.detected) {
      throw StateError('BCD の読み戻し検証に失敗しました: ${after.detail}');
    }
  }
}
