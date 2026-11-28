# A container image holding nothing but the relay and what it links against.
# The Dockerfile builds the smaller, fully static one. Runs as a non-root
# user, listens on 7647, keeps its one SQLite file in /data.
{
  dockerTools,
  snip-server,
}:
dockerTools.buildLayeredImage {
  name = "snip-server";
  tag = snip-server.version;
  # /data has to exist and belong to the user for an unmounted run to work.
  fakeRootCommands = ''
    mkdir -p data
    chown 65532:65532 data
  '';
  config = {
    Entrypoint = [ "${snip-server}/bin/snip-server" ];
    User = "65532:65532";
    Env = [
      "SNIP_DATA=/data"
      "SNIP_LISTEN=0.0.0.0:7647"
    ];
    ExposedPorts."7647/tcp" = { };
    Volumes."/data" = { };
  };
}
