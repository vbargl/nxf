{
  config,
  lib,
  cfg,
  group,
  runPath,
  runEnvironment,
  runService,
}:
{
  systemd.sockets.nxf-worker = {
    wantedBy = [ "sockets.target" ];
    listenStreams = [ "/run/nxf/worker.sock" ];
    socketConfig = {
      Accept = true;
      SocketMode = "0600";
      SocketUser = group;
      MaxConnections = 16;
      RemoveOnStop = true;
    };
  };
  systemd.services."nxf-worker@" = {
    wants = [ "nxf-permissions.service" ];
    after = [ "nxf-permissions.service" ];
    restartIfChanged = false;
    stopIfChanged = false;
    unitConfig.X-StopOnRemoval = false;
    path = runPath;
    environment = runEnvironment;
    serviceConfig = runService // {
      StandardInput = "socket";
      StandardOutput = "socket";
      StandardError = "journal";
      ExecStart = "${lib.getExe cfg.package} api-worker";
    };
  };
  systemd.paths.nxf-credentials = {
    wantedBy = [ "multi-user.target" ];
    pathConfig.PathChanged = [
      cfg.api.ca
      cfg.api.cert
      cfg.api.key
    ];
  };
  systemd.services.nxf-credentials = {
    serviceConfig = {
      Type = "oneshot";
      ExecStart = "${config.systemd.package}/bin/systemctl try-restart nxf-api.service";
    };
  };
  assertions = [
    {
      assertion =
        cfg.managed
        && builtins.all (p: lib.hasPrefix "/" p && !(lib.hasPrefix "/nix/store/" p)) [
          cfg.api.ca
          cfg.api.cert
          cfg.api.key
        ];
      message = "The nxf API needs managed mode and absolute credential paths outside the Nix store.";
    }
  ];
  systemd.services.nxf-api = {
    requires = [ "nxf-worker.socket" ];
    description = "Manage this machine over mutual TLS";
    wantedBy = [ "multi-user.target" ];
    wants = [
      "network-online.target"
      "nxf-permissions.service"
    ];
    after = [
      "network-online.target"
      "nxf-permissions.service"
    ];
    environment = runEnvironment // {
      NXF_API_SOCKET = "/run/nxf/worker.sock";
    };
    serviceConfig = runService // {
      LoadCredential = [
        "ca:${cfg.api.ca}"
        "cert:${cfg.api.cert}"
        "key:${cfg.api.key}"
      ];
      ExecStart = "${lib.getExe cfg.package} api --listen ${lib.escapeShellArg cfg.api.listen} --ca %d/ca --cert %d/cert --key %d/key";
      Restart = "on-failure";
      RestartSec = 5;
    };
  };
}
