# services.snip-server: the sync relay as a systemd service.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.snip-server;
in
{
  options.services.snip-server = {
    enable = lib.mkEnableOption "snip-server, the sync relay for the snip activity timer";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.snip-server;
      defaultText = lib.literalExpression "snip.packages.\${system}.snip-server";
      description = "The snip-server package to run.";
    };
    listen = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1:7647";
      description = "Address and port to listen on. Plain HTTP: put a reverse proxy with TLS in front.";
    };
    tokenFile = lib.mkOption {
      type = lib.types.path;
      example = "/run/secrets/snip-token";
      description = "File holding the bearer token every device presents. Read by systemd, so it can be root-only.";
    };
    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Open the listen port in the firewall.";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.services.snip-server = {
      description = "snip sync relay";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      environment = {
        SNIP_LISTEN = cfg.listen;
        SNIP_DATA = "/var/lib/snip-server";
        SNIP_TOKEN_FILE = "%d/token";
      };
      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        LoadCredential = "token:${cfg.tokenFile}";
        DynamicUser = true;
        StateDirectory = "snip-server";
        Restart = "on-failure";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
        ];
        MemoryMax = "128M";
      };
    };
    networking.firewall.allowedTCPPorts = lib.mkIf cfg.openFirewall [
      (lib.toInt (lib.last (lib.splitString ":" cfg.listen)))
    ];
  };
}
