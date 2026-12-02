# Automatic updates of this machine flake with nxf.
#
# The options are those of nxf.nixosModules.default, which the flake must
# import next to this file. Each is shown with its default; uncomment a
# line to change it.
{ config, ... }:
{
  # Directory of the machine flake: a local Git repository with a
  # `flake.lock` and one configuration under `nixosConfigurations`. The
  # user `nxf`, which runs the update, owns it, and the group `nxf` may
  # write it, so every member of the group can work with nxf.
  # services.nxf.flake = "/etc/nixos";

  services.nxf.autoUpdate = {
    enable = true;

    # When the update starts, as a systemd calendar expression.
    # schedule = "*-*-* 00/6:00:00";

    # The update starts up to this many seconds after the schedule.
    # randomizedDelay = 3600;

    # Keep the same delay on every run. systemd derives it from the
    # machine ID, so machines spread out and each keeps its own slot.
    # fixedDelay = true;

    # The update is stopped after this many seconds.
    # updateTimeout = 10800;

    # What the automatic update does with an input that has no entry in
    # `inputs`. With `off` it leaves the input alone, which is then
    # updated by hand. With `flag` it tries, and an update that cannot be
    # fetched or does not build is only recorded: the run goes on and
    # does not fail, and `nxf status` shows the record. With `report` it
    # does the same, and the `hooks.failure` runs after the run.
    # strategy = "report";

    # The strategy of single inputs of the machine flake, by name. nxf
    # reads the strategies from the configuration in the checkout, so a
    # commit changes them, without a switch.
    # inputs = { };

    # Shell scripts that must all succeed after an automatic switch. They
    # are those of the new configuration, run in name order, and are
    # repeated until all pass or `health.timeout` runs out. Then the
    # previous system is activated again and the revision is not tried
    # again until a newer one comes.
    # health.checks = { };

    # Seconds the health checks have to pass.
    # health.timeout = 300;

    # Seconds between two rounds of health checks.
    # health.interval = 10;

    # A shell script that is asked before an automatic update starts.
    # When one of its commands fails, the run is skipped: it reports
    # `skipped` with the last line the script printed, and nothing is
    # fetched, built or activated. Updates run by hand do not ask it.
    # hooks.check = "";

    # A shell script that runs after an automatic update in which a
    # task failed, such as a switch or a health check, which could not
    # update an input whose strategy is `report`, or which could not go
    # on, before or after its tasks. It finds the results of the run as
    # JSON in the file `$NXF_RESULTS`.
    # When it fails itself, that is reported as the result `hook`.
    # hooks.failure = "";

    # Seconds the `hooks.check` and the `hooks.failure` each have to end.
    # hooks.timeout = 60;

    # The identity of the lockfile commits of every task, by the timer
    # and by hand: tasks run as the user `nxf`, whoever starts them. The
    # e-mail is empty by default: the commits stay on the machine and
    # nobody writes to their author. With null, Git's own configuration
    # decides.
    # git.identity = { name = "nxf"; email = ""; };

    # Git settings of every task, by the timer and by hand, and so of every
    # Git input that Nix fetches for them: `section.key` or
    # `section.subsection.key`, as `git config` names them. A list gives a
    # key several values. Not together with `configFile`.
    # git.config = { };

    # A Git configuration file for every task, read as `include.path`: a
    # file committed beside the flake, or one outside the store. The user
    # `nxf` must be able to read it. Not together with `config`; put
    # tokens in `credentialsFile`, not here.
    # git.configFile = null;

    # A file in the format of git-credential-store, one
    # `https://user:token@host` line per host, for inputs fetched with Git
    # over HTTPS. It may be anywhere outside the Nix store; the user
    # `nxf` must be able to read it, and nobody else should. Give it as a
    # string: Nix copies a path literal into the store.
    # git.credentialsFile = null;

    # A nix.conf fragment for the update only, such as
    # `access-tokens = github.com=<token>` for `github:` inputs or
    # `netrc-file = <path>` for tarball inputs. It may be anywhere outside the
    # Nix store; the user `nxf` must be able to read it, and nobody else
    # should. Give it as a string: Nix copies a path literal into the store.
    # nixConfigFile = null;
  };
}
