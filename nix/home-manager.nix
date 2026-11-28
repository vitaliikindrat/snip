# programs.snip: the package on PATH and, optionally, its config file.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.snip;
  toml = pkgs.formats.toml { };
in
{
  options.programs.snip = {
    enable = lib.mkEnableOption "snip, a personal activity timer";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.snip;
      defaultText = lib.literalExpression "snip.packages.\${system}.snip";
      description = "The snip package to install.";
    };
    settings = lib.mkOption {
      inherit (toml) type;
      default = { };
      example = lib.literalExpression ''
        {
          day_start = "05:00";
          pomodoro.work = "50m";
          server = {
            url = "https://snip.example.org";
            token_file = "~/.config/snip/token";
          };
        }
      '';
      description = ''
        Written to {file}`$XDG_CONFIG_HOME/snip/config.toml`; see
        `snip config show` for every key and its default. Left empty, no file
        is written and snip runs on its defaults. Keep the sync token out of
        here (it would land in the Nix store): use `server.token_file`.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];
    xdg.configFile."snip/config.toml" = lib.mkIf (cfg.settings != { }) {
      source = toml.generate "snip-config.toml" cfg.settings;
    };
  };
}
