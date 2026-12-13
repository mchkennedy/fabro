# <@ project_name | oneline @>

Guidance for people and agents working in this repository.

## Checks

<% if generic %>Run `./.fabro/checks.sh`. It formats, builds, lints and tests the project and must pass before a change is finished. `./.fabro/setup.sh` installs what it needs.
<% else %>Run these before a change is finished:

```sh
<% for command in check_commands %><@ command | oneline @>
<% endfor %>```
<% endif %>
## How work flows

Work is specified in `docs/specs/`, planned in `docs/plans/`, then implemented, tested and reviewed by the Fabro workflows in `.fabro/workflows/`. See `.fabro/README.md`.

## Conventions

Add the conventions this project follows: layout, naming, error handling, testing style.
