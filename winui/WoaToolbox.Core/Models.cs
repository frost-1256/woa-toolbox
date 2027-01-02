using System.Text.Json.Serialization;

namespace WoaToolbox.Core;

public sealed record HardwareMetadataDto(
    [property: JsonPropertyName("storage_type")] string StorageType,
    [property: JsonPropertyName("ab_slots")] bool AbSlots,
    [property: JsonPropertyName("display_panel")] string DisplayPanel,
    [property: JsonPropertyName("bootloader_notes")] List<string> BootloaderNotes,
    [property: JsonPropertyName("driver_repo_url")] string? DriverRepoUrl
);

public sealed record StorageProfileDto(
    [property: JsonPropertyName("disk")] string Disk,
    [property: JsonPropertyName("expected_sector_size")] uint? ExpectedSectorSize,
    [property: JsonPropertyName("udc")] string Udc,
    [property: JsonPropertyName("mass_storage_supported")] bool MassStorageSupported,
    [property: JsonPropertyName("ram_gb")] int? RamGb,
    [property: JsonPropertyName("storage_gb")] int? StorageGb,
    [property: JsonPropertyName("min_disk_gib")] int? MinDiskGib,
    [property: JsonPropertyName("max_disk_gib")] int? MaxDiskGib,
    [property: JsonPropertyName("forbidden_luns")] List<string> ForbiddenLuns,
    [property: JsonPropertyName("required_backup_partitions")] List<string> RequiredBackupPartitions,
    [property: JsonPropertyName("extra_frozen_partitions")] List<string> ExtraFrozenPartitions
);

public sealed record UefiProfileDto(
    [property: JsonPropertyName("fastboot_boot_supported")] bool FastbootBootSupported,
    [property: JsonPropertyName("repository")] string Repository,
    [property: JsonPropertyName("main_branch")] string MainBranch,
    [property: JsonPropertyName("workflow")] string Workflow,
    [property: JsonPropertyName("artifact")] string Artifact,
    [property: JsonPropertyName("image_prefix")] string ImagePrefix,
    [property: JsonPropertyName("required_fix_commit")] string? RequiredFixCommit,
    [property: JsonPropertyName("required_fix_tag")] string? RequiredFixTag,
    [property: JsonPropertyName("required_fix_label")] string? RequiredFixLabel,
    [property: JsonPropertyName("fallback_artifacts")] List<string>? FallbackArtifacts = null,
    [property: JsonPropertyName("recommended_commit")] string? RecommendedCommit = null,
    [property: JsonPropertyName("recommended_tag")] string? RecommendedTag = null,
    [property: JsonPropertyName("recommended_label")] string? RecommendedLabel = null
);

public sealed record GpuProfileDto(
    [property: JsonPropertyName("epinephrine_supported")] bool EpinephrineSupported,
    [property: JsonPropertyName("driver_stack")] string DriverStack,
    [property: JsonPropertyName("hardware_id")] string HardwareId,
    [property: JsonPropertyName("instance")] string Instance,
    [property: JsonPropertyName("expected_major")] string? ExpectedMajor,
    [property: JsonPropertyName("missing_hint")] string MissingHint
);

public sealed record DeviceProfileDto(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("display_name")] string DisplayName,
    [property: JsonPropertyName("soc")] string Soc,
    [property: JsonPropertyName("variant")] string Variant,
    [property: JsonPropertyName("support_tier")] string SupportTier,
    [property: JsonPropertyName("description")] string Description,
    [property: JsonPropertyName("is_generic")] bool IsGeneric,
    [property: JsonPropertyName("is_custom")] bool IsCustom,
    [property: JsonPropertyName("cautions")] List<string> Cautions,
    [property: JsonPropertyName("hardware")] HardwareMetadataDto Hardware,
    [property: JsonPropertyName("storage")] StorageProfileDto Storage,
    [property: JsonPropertyName("gpu")] GpuProfileDto Gpu,
    [property: JsonPropertyName("uefi")] UefiProfileDto Uefi
);

public sealed class SettingsDto
{
    [JsonPropertyName("adb_path")] public string AdbPath { get; set; } = "";
    [JsonPropertyName("fastboot_path")] public string FastbootPath { get; set; } = "";
    [JsonPropertyName("winrm_computer")] public string WinrmComputer { get; set; } = "";
    [JsonPropertyName("winrm_credential_xml")] public string WinrmCredentialXml { get; set; } = "";
    [JsonPropertyName("win_drive")] public string WinDrive { get; set; } = "R:";
    [JsonPropertyName("esp_drive")] public string EspDrive { get; set; } = "Y:";
    [JsonPropertyName("dark_theme")] public bool DarkTheme { get; set; } = true;
    [JsonPropertyName("auto_gadget")] public bool AutoGadget { get; set; }
    [JsonPropertyName("backup_dir")] public string BackupDir { get; set; } = "";
    [JsonPropertyName("uefi_dir")] public string UefiDir { get; set; } = "";
    [JsonPropertyName("last_serial")] public string LastSerial { get; set; } = "";
    [JsonPropertyName("profile_id")] public string ProfileId { get; set; } = "";
}

public sealed record DeviceDto(
    [property: JsonPropertyName("serial")] string Serial,
    [property: JsonPropertyName("mode")] string Mode,
    [property: JsonPropertyName("product")] string? Product
);

public sealed record ProbeDto(
    [property: JsonPropertyName("devices")] List<DeviceDto> Devices,
    [property: JsonPropertyName("adb_available")] bool AdbAvailable,
    [property: JsonPropertyName("fastboot_available")] bool FastbootAvailable
);

public sealed record DeviceStateDto(
    [property: JsonPropertyName("probe")] ProbeDto Probe,
    [property: JsonPropertyName("pin_state")] string PinState,
    [property: JsonPropertyName("pinned_serial")] string? PinnedSerial,
    [property: JsonPropertyName("candidates")] List<DeviceDto> Candidates,
    [property: JsonPropertyName("selected_device")] DeviceDto? SelectedDevice,
    [property: JsonPropertyName("active_profile")] DeviceProfileDto ActiveProfile
);

public sealed record PartitionDto(
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("first_lba")] ulong FirstLba,
    [property: JsonPropertyName("last_lba")] ulong LastLba,
    [property: JsonPropertyName("size_bytes")] ulong SizeBytes,
    [property: JsonPropertyName("size_human")] string SizeHuman,
    [property: JsonPropertyName("frozen")] bool Frozen,
    [property: JsonPropertyName("restorable")] bool Restorable,
    [property: JsonPropertyName("recommended_backup")] bool RecommendedBackup
);

public sealed record GptDto(
    [property: JsonPropertyName("sector_size")] uint SectorSize,
    [property: JsonPropertyName("total_lbas")] ulong TotalLbas,
    [property: JsonPropertyName("total_bytes")] ulong TotalBytes,
    [property: JsonPropertyName("total_human")] string TotalHuman,
    [property: JsonPropertyName("layout")] string Layout,
    [property: JsonPropertyName("layout_label")] string LayoutLabel,
    [property: JsonPropertyName("fingerprint")] string Fingerprint,
    [property: JsonPropertyName("copies_match")] bool CopiesMatch,
    [property: JsonPropertyName("backup_error")] string? BackupError,
    [property: JsonPropertyName("partitions")] List<PartitionDto> Partitions
);

public sealed record MassStorageDto(
    [property: JsonPropertyName("enabled")] bool Enabled,
    [property: JsonPropertyName("disk")] string? Disk
);

public sealed record DeviceInfoDto(
    [property: JsonPropertyName("serial")] string Serial,
    [property: JsonPropertyName("mode")] string Mode,
    [property: JsonPropertyName("mode_label")] string ModeLabel,
    [property: JsonPropertyName("product")] string? Product,
    [property: JsonPropertyName("disk_gib")] ulong? DiskGib,
    [property: JsonPropertyName("variant_warning")] string? VariantWarning,
    [property: JsonPropertyName("mass_storage")] MassStorageDto? MassStorage,
    [property: JsonPropertyName("gpt")] GptDto? Gpt,
    [property: JsonPropertyName("active_profile")] DeviceProfileDto ActiveProfile
);

public sealed record VolumeEntryDto(
    [property: JsonPropertyName("letter")] string Letter,
    [property: JsonPropertyName("label")] string Label,
    [property: JsonPropertyName("fs")] string Fs,
    [property: JsonPropertyName("size")] ulong Size,
    [property: JsonPropertyName("windows")] bool Windows,
    [property: JsonPropertyName("esp")] bool Esp,
    [property: JsonPropertyName("gadget")] bool Gadget
);

public sealed record GadgetDiskDto(
    [property: JsonPropertyName("disk")] uint Disk,
    [property: JsonPropertyName("letters")] List<string?> Letters
);

public sealed record VolumesDto(
    [property: JsonPropertyName("volumes")] List<VolumeEntryDto> Volumes,
    [property: JsonPropertyName("gadget")] GadgetDiskDto? Gadget,
    [property: JsonPropertyName("gadget_disks")] uint GadgetDisks,
    [property: JsonPropertyName("offline_gadget_disks")] uint OfflineGadgetDisks,
    [property: JsonPropertyName("offline_gadget_disk")] uint? OfflineGadgetDisk,
    [property: JsonPropertyName("gadget_matches_phone")] bool GadgetMatchesPhone,
    [property: JsonPropertyName("suggested_win")] string? SuggestedWin,
    [property: JsonPropertyName("suggested_esp")] string? SuggestedEsp
);

public sealed record RepairDto(
    [property: JsonPropertyName("summary")] string Summary,
    [property: JsonPropertyName("recommended")] bool Recommended,
    [property: JsonPropertyName("needs_backup")] string? NeedsBackup
);

public sealed record DoctorCheckDto(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("group")] string Group,
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("status")] string Status,
    [property: JsonPropertyName("detail")] string Detail,
    [property: JsonPropertyName("repair")] RepairDto? Repair
);

public sealed record DoctorReportDto(
    [property: JsonPropertyName("target")] string Target,
    [property: JsonPropertyName("offline")] bool Offline,
    [property: JsonPropertyName("control_set")] string ControlSet,
    [property: JsonPropertyName("profile_id")] string ProfileId,
    [property: JsonPropertyName("checks")] List<DoctorCheckDto> Checks
);

public sealed record DoctorSummaryDto(
    [property: JsonPropertyName("pass")] int Pass,
    [property: JsonPropertyName("warn")] int Warn,
    [property: JsonPropertyName("fail")] int Fail,
    [property: JsonPropertyName("skip")] int Skip
);

public sealed record DoctorResultDto(
    [property: JsonPropertyName("target")] string Target,
    [property: JsonPropertyName("profile")] DeviceProfileDto Profile,
    [property: JsonPropertyName("report")] DoctorReportDto Report,
    [property: JsonPropertyName("summary")] DoctorSummaryDto Summary,
    [property: JsonPropertyName("recommended")] List<string> Recommended,
    [property: JsonPropertyName("hw_matched")] bool HwMatched
);

public sealed record ConfigBackupLoadedDto(
    [property: JsonPropertyName("dir")] string Dir,
    [property: JsonPropertyName("files")] List<string> Files
);

public sealed record StatusItemDto(
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("status")] string Status,
    [property: JsonPropertyName("detail")] string Detail
);

public sealed record DriverPackageDto(
    [property: JsonPropertyName("inf")] string Inf,
    [property: JsonPropertyName("version")] string Version
);

public sealed record GpuStateDto(
    [property: JsonPropertyName("target")] string Target,
    [property: JsonPropertyName("driver")] StatusItemDto Driver,
    [property: JsonPropertyName("configured_mode")] object? ConfiguredMode,
    [property: JsonPropertyName("strikes")] uint Strikes,
    [property: JsonPropertyName("settings")] List<List<string>> Settings,
    [property: JsonPropertyName("gpu_started")] bool? GpuStarted,
    [property: JsonPropertyName("firmware")] List<StatusItemDto> Firmware,
    [property: JsonPropertyName("dll_access")] List<StatusItemDto> DllAccess,
    [property: JsonPropertyName("diagnostics")] List<StatusItemDto> Diagnostics,
    [property: JsonPropertyName("packages")] List<DriverPackageDto> Packages,
    [property: JsonPropertyName("umd_cfg")] string? UmdCfg,
    [property: JsonPropertyName("warp_only")] bool WarpOnly,
    [property: JsonPropertyName("cfg_problems")] List<string> CfgProblems
);

public sealed record GpuResultDto(
    [property: JsonPropertyName("target")] string Target,
    [property: JsonPropertyName("profile")] DeviceProfileDto Profile,
    [property: JsonPropertyName("state")] GpuStateDto State,
    [property: JsonPropertyName("apps_text")] string AppsText,
    [property: JsonPropertyName("umd_log_tail")] List<string> UmdLogTail,
    [property: JsonPropertyName("umd_vk_log_tail")] List<string> UmdVkLogTail,
    [property: JsonPropertyName("resolved_instance")] string? ResolvedInstance,
    [property: JsonPropertyName("hw_matched")] bool HwMatched
);

public sealed record UefiImageDto(
    [property: JsonPropertyName("file")] string File,
    [property: JsonPropertyName("sha256")] string Sha256,
    [property: JsonPropertyName("size")] ulong Size,
    [property: JsonPropertyName("header_version")] uint HeaderVersion,
    [property: JsonPropertyName("added_at")] string AddedAt,
    [property: JsonPropertyName("tags")] List<string> Tags,
    [property: JsonPropertyName("note")] string Note,
    [property: JsonPropertyName("source")] string? Source
);

public sealed record UefiListDto(
    [property: JsonPropertyName("images")] List<UefiImageDto> Images,
    [property: JsonPropertyName("profile_uefi")] UefiProfileDto ProfileUefi,
    [property: JsonPropertyName("has_github")] bool HasGithub
);

public sealed record UefiBuildDto(
    [property: JsonPropertyName("run_number")] ulong RunNumber,
    [property: JsonPropertyName("branch")] string Branch,
    [property: JsonPropertyName("commit")] string Commit,
    [property: JsonPropertyName("created_at")] string CreatedAt,
    [property: JsonPropertyName("size")] ulong Size,
    [property: JsonPropertyName("irm_fix")] bool? IrmFix,
    [property: JsonPropertyName("is_main")] bool IsMain,
    [property: JsonPropertyName("image_name")] string ImageName,
    [property: JsonPropertyName("recommended_fix")] bool? RecommendedFix = null,
    [property: JsonPropertyName("artifact_name")] string? ArtifactName = null
);

public sealed record UefiBuildsDto(
    [property: JsonPropertyName("builds")] List<UefiBuildDto> Builds,
    [property: JsonPropertyName("main_head")] string? MainHead,
    [property: JsonPropertyName("recommended_run")] ulong? RecommendedRun,
    [property: JsonPropertyName("warning")] string? Warning,
    [property: JsonPropertyName("profile_uefi")] UefiProfileDto ProfileUefi
);

public sealed record BackupFileDto(
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("file_name")] string FileName,
    [property: JsonPropertyName("size_bytes")] ulong SizeBytes,
    [property: JsonPropertyName("size_human")] string SizeHuman,
    [property: JsonPropertyName("sha256")] string Sha256,
    [property: JsonPropertyName("restorable")] bool Restorable
);

public sealed record BackupDto(
    [property: JsonPropertyName("dir")] string Dir,
    [property: JsonPropertyName("folder_name")] string FolderName,
    [property: JsonPropertyName("serial")] string Serial,
    [property: JsonPropertyName("product")] string Product,
    [property: JsonPropertyName("created_at")] string CreatedAt,
    [property: JsonPropertyName("layout_fingerprint")] string LayoutFingerprint,
    [property: JsonPropertyName("sector_size")] uint SectorSize,
    [property: JsonPropertyName("total_lbas")] ulong TotalLbas,
    [property: JsonPropertyName("has_gpt")] bool HasGpt,
    [property: JsonPropertyName("files")] List<BackupFileDto> Files
);

public sealed record BackupsListDto(
    [property: JsonPropertyName("backups")] List<BackupDto> Backups
);

public sealed record PlanStepDto(
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("commands")] List<string> Commands
);

public sealed record PlanTargetDto(
    [property: JsonPropertyName("serial")] string? Serial,
    [property: JsonPropertyName("mode")] string? Mode,
    [property: JsonPropertyName("gpt_fingerprint")] string? GptFingerprint,
    [property: JsonPropertyName("windows")] string? Windows
);

public sealed record PlanDto(
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("risk")] string Risk,
    [property: JsonPropertyName("risk_label")] string RiskLabel,
    [property: JsonPropertyName("risk_level")] int RiskLevel,
    [property: JsonPropertyName("target")] PlanTargetDto Target,
    [property: JsonPropertyName("steps")] List<PlanStepDto> Steps,
    [property: JsonPropertyName("warnings")] List<string> Warnings,
    [property: JsonPropertyName("confirm_text")] string? ConfirmText,
    [property: JsonPropertyName("requires_typed_confirmation")] bool RequiresTypedConfirmation,
    [property: JsonPropertyName("expires_in_seconds")] ulong ExpiresInSeconds
);

public sealed record PlanEnvelopeDto(
    [property: JsonPropertyName("plan_id")] string PlanId,
    [property: JsonPropertyName("plan")] PlanDto Plan
);

public sealed record ExecuteStartedDto(
    [property: JsonPropertyName("op_id")] string OpId,
    [property: JsonPropertyName("title")] string Title
);

public sealed record ProgressEventDto(
    [property: JsonPropertyName("op_id")] string OpId,
    [property: JsonPropertyName("message")] string Message,
    [property: JsonPropertyName("done")] ulong? Done,
    [property: JsonPropertyName("total")] ulong? Total
);

public sealed record OutcomeDto(
    [property: JsonPropertyName("lines")] List<string> Lines,
    [property: JsonPropertyName("folder")] string? Folder
);

public sealed record CompletedEventDto(
    [property: JsonPropertyName("op_id")] string OpId,
    [property: JsonPropertyName("title")] string Title,
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("outcome")] OutcomeDto? Outcome,
    [property: JsonPropertyName("error")] string? Error
);

public sealed record LogEntryDto(
    [property: JsonPropertyName("at")] string At,
    [property: JsonPropertyName("level")] string Level,
    [property: JsonPropertyName("text")] string Text,
    [property: JsonPropertyName("line")] string Line
);

public sealed record LogsListDto(
    [property: JsonPropertyName("entries")] List<LogEntryDto> Entries
);

public sealed record ProfilesListDto(
    [property: JsonPropertyName("profiles")] List<DeviceProfileDto> Profiles,
    [property: JsonPropertyName("warnings")] List<string> Warnings,
    [property: JsonPropertyName("selected_profile_id")] string SelectedProfileId,
    [property: JsonPropertyName("active_profile")] DeviceProfileDto ActiveProfile,
    [property: JsonPropertyName("profiles_dir")] string ProfilesDir
);

public sealed record GeneratedProfileResultDto(
    [property: JsonPropertyName("profiles")] List<DeviceProfileDto> Profiles,
    [property: JsonPropertyName("warnings")] List<string> Warnings,
    [property: JsonPropertyName("selected_profile_id")] string SelectedProfileId,
    [property: JsonPropertyName("active_profile")] DeviceProfileDto ActiveProfile,
    [property: JsonPropertyName("profiles_dir")] string ProfilesDir,
    [property: JsonPropertyName("saved_path")] string SavedPath,
    [property: JsonPropertyName("generated_profile")] DeviceProfileDto GeneratedProfile
);

public sealed record InitResultDto(
    [property: JsonPropertyName("version")] string Version,
    [property: JsonPropertyName("demo")] bool Demo,
    [property: JsonPropertyName("elevated")] bool Elevated,
    [property: JsonPropertyName("data_dir")] string DataDir,
    [property: JsonPropertyName("profiles_dir")] string ProfilesDir,
    [property: JsonPropertyName("backup_dir")] string BackupDir,
    [property: JsonPropertyName("uefi_dir")] string UefiDir,
    [property: JsonPropertyName("settings")] SettingsDto Settings,
    [property: JsonPropertyName("profiles")] List<DeviceProfileDto> Profiles,
    [property: JsonPropertyName("profile_warnings")] List<string> ProfileWarnings,
    [property: JsonPropertyName("selected_profile_id")] string SelectedProfileId,
    [property: JsonPropertyName("active_profile")] DeviceProfileDto ActiveProfile,
    [property: JsonPropertyName("images")] List<UefiImageDto> Images,
    [property: JsonPropertyName("backups")] List<BackupDto> Backups,
    [property: JsonPropertyName("has_env_github_token")] bool HasEnvGithubToken
);
