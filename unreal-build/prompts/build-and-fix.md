Build this Unreal project and fix what fails, until it builds: $ARGUMENTS

Find the project with unreal_project__list_projects. Build its Editor target (or the target named
above) with unreal_build__build and poll unreal_build__build_status until it finishes -- do not start
it twice. If it failed, read unreal_build__build_errors, fix the first error first, and check any
Build.cs change with unreal_project__module_dependencies before building again. Stop after five
attempts and tell me what is left. When it builds, tell me what you changed and why.
