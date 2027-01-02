using WoaToolbox.Core;
using Xunit;

namespace WoaToolbox.Core.Tests;

public sealed class BridgeClientTests
{
    [Fact]
    public async Task DemoRoundTrip_ProfilesDoctorGpuUefiAndPlanExecute()
    {
        await using var client = BridgeClient.Start(demo: true);

        var init = await client.CallAsync<InitResultDto>("app.init");
        Assert.True(init.Demo);
        Assert.Equal(5, init.Profiles.Count);
        Assert.Contains(init.Profiles, p => p.Id == "spacewar-8-128" && p.Storage.RamGb == 8 && p.Storage.StorageGb == 128);
        Assert.Contains(init.Profiles, p => p.Id == "spacewar-8-256" && p.Storage.StorageGb == 256);
        Assert.Contains(init.Profiles, p => p.Id == "spacewar-12-256" && p.Storage.RamGb == 12 && p.Storage.StorageGb == 256);
        Assert.Contains(init.Profiles, p => p.Id == "vili");
        Assert.Contains(init.Profiles, p => p.Id == "generic-qcom-woa");

        var probe = await client.CallAsync<DeviceStateDto>("device.probe");
        Assert.Equal("connected", probe.PinState);
        Assert.NotNull(probe.SelectedDevice);

        var info = await client.CallAsync<DeviceInfoDto>("device.info");
        Assert.Equal("Spacewar", info.Product);
        Assert.Equal("spacewar-8-128", info.ActiveProfile.Id);
        Assert.Null(info.VariantWarning);
        Assert.NotNull(info.Gpt);
        Assert.True(info.Gpt!.CopiesMatch);

        var doctor = await client.CallAsync<DoctorResultDto>("doctor.run", new { mode = "offline", win_drive = "R:", esp_drive = "Y:" });
        Assert.Equal(54, doctor.Report.Checks.Count);
        Assert.True(doctor.Summary.Fail > 0);

        var gpu = await client.CallAsync<GpuResultDto>("gpu.status", new { mode = "offline", win_drive = "R:" });
        Assert.Equal("PASS", gpu.State.Driver.Status);

        var builds = await client.CallAsync<UefiBuildsDto>("uefi.builds", new { });
        Assert.Equal(86UL, builds.RecommendedRun);

        // Execute a confirmed repair plan and await completion event
        var doneTcs = new TaskCompletionSource<CompletedEventDto>(TaskCreationOptions.RunContinuationsAsynchronously);
        client.OperationCompleted += ev => doneTcs.TrySetResult(ev);

        var planEnv = await client.CallAsync<PlanEnvelopeDto>("plan.create", new { kind = "repair", checks = new[] { "service_qci2c" } });
        Assert.Equal("medium", planEnv.Plan.Risk);
        Assert.False(planEnv.Plan.RequiresTypedConfirmation);

        var started = await client.CallAsync<ExecuteStartedDto>("plan.execute", new { plan_id = planEnv.PlanId, typed_confirmation = "" });
        Assert.False(string.IsNullOrWhiteSpace(started.OpId));

        var completed = await doneTcs.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.True(completed.Ok, completed.Error);
        Assert.Equal(started.OpId, completed.OpId);

        // Switching to vili profile omits spacewar-only checks
        var switched = await client.CallAsync<ProfilesListDto>("profiles.select", new { profile_id = "vili" });
        Assert.Equal("vili", switched.ActiveProfile.Id);
        var viliDoc = await client.CallAsync<DoctorResultDto>("doctor.run", new { mode = "offline", win_drive = "R:", esp_drive = "Y:" });
        Assert.Equal("vili", viliDoc.Profile.Id);
        Assert.DoesNotContain(viliDoc.Report.Checks, c => c.Id == "wifi_pilc");
        Assert.Contains(viliDoc.Report.Checks, c => c.Id == "bcd_testsigning");

        // Generic profile hides Epinephrine GPU management and enforces guardrails
        var gen = await client.CallAsync<ProfilesListDto>("profiles.select", new { profile_id = "generic-qcom-woa" });
        Assert.Equal("generic", gen.ActiveProfile.SupportTier);
        Assert.False(gen.ActiveProfile.Gpu.EpinephrineSupported);
        Assert.NotEmpty(gen.ActiveProfile.Cautions);
        await Assert.ThrowsAsync<BridgeException>(async () =>
            await client.CallAsync<GpuResultDto>("gpu.status", new { mode = "offline", win_drive = "R:" }));
    }

    [Fact]
    public async Task GenerateProfileFromCurrentDevice_SavesActivatesAndEvaluatesCleanly()
    {
        var tempDir = Path.Combine(Path.GetTempPath(), "woa-toolbox-test-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(tempDir);
        try
        {
            await using var client = BridgeClient.Start(demo: true, dataDir: tempDir);
            _ = await client.CallAsync<InitResultDto>("app.init");
            _ = await client.CallAsync<DoctorResultDto>("doctor.run", new { mode = "offline", win_drive = "R:", esp_drive = "Y:" });

            var generated = await client.CallAsync<GeneratedProfileResultDto>("profiles.generate", new
            {
                id = "custom-golden-8-128",
                display_name = "Custom Golden Phone",
                soc = "Snapdragon 778G+",
                use_cached = true
            });

            Assert.Equal("custom-golden-8-128", generated.ActiveProfile.Id);
            Assert.Equal("custom-golden-8-128", generated.GeneratedProfile.Id);
            Assert.True(File.Exists(generated.SavedPath));
            Assert.Contains(generated.Profiles, p => p.Id == "custom-golden-8-128" && p.IsCustom);

            var recheck = await client.CallAsync<DoctorResultDto>("doctor.run", new { mode = "offline", win_drive = "R:", esp_drive = "Y:" });
            Assert.Equal("custom-golden-8-128", recheck.Profile.Id);
            Assert.True(recheck.Report.Checks.Count > 0);
        }
        finally
        {
            try
            {
                Directory.Delete(tempDir, recursive: true);
            }
            catch
            {
            }
        }
    }
}
