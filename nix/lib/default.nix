{ self, nixpkgs }:
let
  # Return plain runtime strings. Never import or read the machine's secrets.
  secretPath =
    name:
    assert
      builtins.isString name
      && !builtins.hasContext name
      && builtins.match "[A-Za-z0-9_][A-Za-z0-9._-]*(/[A-Za-z0-9_][A-Za-z0-9._-]*)*" name != null;
    "/etc/nixos/secrets/${name}";
in
{
  inherit secretPath;

  # One systemd serviceConfig.LoadCredential entry.
  secretCredential =
    id: name:
    assert
      builtins.isString id
      && !builtins.hasContext id
      && builtins.match "[A-Za-z0-9_][A-Za-z0-9._-]*" id != null;
    "${id}:${secretPath name}";

  # A machine owns its module list. Importing the nxf module enables no services.
  mkMachine =
    {
      inputs,
      modules,
      specialArgs ? { },
      ...
    }@args:
    nixpkgs.lib.nixosSystem (
      (removeAttrs args [ "inputs" ])
      // {
        specialArgs = specialArgs // {
          inherit inputs;
        };
        modules = [ self.nixosModules.default ] ++ modules;
      }
    );
}
