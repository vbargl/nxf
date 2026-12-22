{
  config,
  lib,
  pkgs,
  cfg,
  runPath,
  runEnvironment,
  runService,
}:
let
  auto = cfg.autoUpdate;
  # A file with tokens must stay out of the store, which everyone can read. A
  # path literal is copied there when it is interpolated.
  secretFile =
    option: example: file:
    let
      name = "services.nxf.autoUpdate.${option}";
    in
    [
      {
        assertion = file == null || !lib.hasPrefix "${builtins.storeDir}/" (toString file);
        message = "${name} is in the Nix store, where everyone can read the tokens: set it to a path outside the store, such as \"${example}\".";
      }
      {
        assertion = !builtins.isPath file;
        message = "${name} is a Nix path, which Nix copies into the store, where everyone can read the tokens: give it as a string, such as \"${example}\".";
      }
    ];

  # systemd takes the seconds as a time span.
  span = seconds: "${toString seconds}s";

  # The update may have started before a switch; use the running system's tools.
  tools = ''
    export PATH=${
      lib.makeBinPath [
        config.systemd.package
        pkgs.coreutils
      ]
    }:/run/current-system/sw/bin:$PATH
  '';

  # One hook as an executable in /etc/nxf/hooks, when the configuration has it.
  # Modules may each add lines, so every command must succeed.
  hook =
    name: script:
    lib.optionalAttrs (script != "") {
      "nxf/hooks/${name}".source = pkgs.writeShellScript "nxf-${name}-hook" ''
        set -e
        ${tools}
        ${script}
      '';
    };
in
{
  assertions = [
    {
      assertion = cfg.flake != "";
      message = "services.nxf.autoUpdate.enable needs services.nxf.flake: set it to the directory of the machine flake, such as \"/etc/nixos\".";
    }
  ]
  ++ [
    {
      assertion = auto.git.config == { } || auto.git.configFile == null;
      message = "services.nxf.autoUpdate.git.config and git.configFile are both set: give the settings in one of them.";
    }
  ]
  ++ secretFile "nixConfigFile" "/run/secrets/nxf-nix.conf" auto.nixConfigFile;

  environment.etc =
    lib.mapAttrs' (
      name: script:
      lib.nameValuePair "nxf/health.d/${name}" {
        # Modules may each add lines to a check, so every command must succeed.
        source = pkgs.writeShellScript "nxf-health-${name}" ''
          set -e
          ${tools}
          ${script}
        '';
      }
    ) auto.health.checks
    // lib.optionalAttrs (auto.health.checks != { }) {
      # nxf reads the times after the switch, so those of the new system count.
      "nxf/health.conf".text = ''
        timeout=${toString auto.health.timeout}
        interval=${toString auto.health.interval}
      '';
    }
    // hook "check" auto.hooks.check
    // hook "failure" auto.hooks.failure;

  systemd.services.nxf-auto-update = {
    description = "Update the machine flake with nxf, build it and switch to it";
    # The switch this service performs must not stop or restart it.
    restartIfChanged = false;
    unitConfig.X-StopOnRemoval = false;
    wants = [
      "network-online.target"
      "nxf-permissions.service"
    ];
    after = [
      "network-online.target"
      "nxf-permissions.service"
    ];
    path = runPath;
    environment = runEnvironment;
    serviceConfig = runService // {
      Type = "oneshot";
      ExecStart = "${lib.getExe cfg.package} scheduled-update";
      TimeoutStartSec = span auto.updateTimeout;
      Nice = 10;
      IOSchedulingClass = "idle";
    };
  };

  systemd.timers.nxf-auto-update = {
    wantedBy = [ "timers.target" ];
    timerConfig = {
      OnCalendar = auto.schedule;
      RandomizedDelaySec = span auto.randomizedDelay;
      FixedRandomDelay = auto.fixedDelay;
      Persistent = true;
    };
  };
}
