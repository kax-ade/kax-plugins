---
name: unreal-cpp
description: Use when writing or changing C++ in an Unreal Engine project -- UCLASS/USTRUCT/UENUM/UFUNCTION/UPROPERTY, GENERATED_BODY, Build.cs module dependencies, includes, or *_API exports -- or when an Unreal build fails in UnrealHeaderTool, the compiler or the linker. Covers the reflection rules UHT enforces, how to add a module dependency safely, and the change-build-test loop with the CADRE Unreal tools.
---

# Unreal C++ that builds the first time

An Unreal build is slow, so a mistake costs minutes, not seconds. Most failed builds are one of a
few rules below. Check them before you build, not after.

## The loop

1. `unreal_project__list_projects` -- get the `projectId`. Then `project_summary` for the engine,
   targets and modules.
2. Before adding a dependency: `unreal_project__find_module` with the name. Use the exact name it
   returns. If it says `engine-plugin` and `pluginEnabledInProject: false`, the `.uproject` must
   enable that plugin too, or UBT fails with "Could not find definition for module".
3. After editing a `Build.cs`: `unreal_project__module_dependencies` -- its `problems` list is what
   UBT would reject.
4. `unreal_build__build` (default: the Editor target, Development). It returns at once; poll
   `unreal_build__build_status` every 20-60 s. **Never start a second build while one runs.**
5. `unreal_build__build_errors` -- fix the **first** error first: later errors are often caused by
   it. Each record has file, line, column, code and the compiler's snippet.
6. `unreal_test__run_tests` with a filter, poll `test_status`, read `last_run`. A test run's
   process can succeed while tests fail: read the `verdict`.

The editor holds the project's DLLs. If a link fails with LNK1104 on `UnrealEditor-<Module>.dll`,
the editor is open: close it, or have the person compile with Live Coding (Ctrl+Alt+F11) inside it.

## Reflection: what UnrealHeaderTool requires

UHT parses headers before the compiler sees them. It is stricter than C++.

- A reflected type's header includes its generated header **last**:
  `#include "MyActor.generated.h"` is the final `#include` in `MyActor.h`, and the file name matches.
- Every `UCLASS`, `USTRUCT` and `UINTERFACE` body starts with `GENERATED_BODY()`.
- Prefixes are not style, UHT checks them: `A` for actors, `U` for other `UObject`s, `F` for
  structs, `E` for enums, `I` for the interface class (`UMyInterface` + `IMyInterface`), `T` for
  templates. `UCLASS() class AMyThing : public UObject` fails.
- Class and struct names are unique across every module the target loads, not just yours.
- `UPROPERTY` types must be reflected or known to UHT: `int32`, `float`, `double`, `bool`,
  `uint8`, `FString`, `FName`, `FText`, `FVector`, other `F` structs marked `USTRUCT`, `UObject*`
  (prefer `TObjectPtr<UType>` in UE5), `TSubclassOf<>`, `TSoftObjectPtr<>`, `TArray<>`, `TMap<>`,
  `TSet<>`, and `UENUM` enums. **Not** `int`, `unsigned`, `std::vector`, `std::string`, raw C arrays
  of non-trivial types, or pointers to non-`UObject`s. `int` compiles in C++ but UHT rejects it.
- A `UENUM` used in Blueprints is `enum class EMyEnum : uint8`.
- `UFUNCTION(BlueprintCallable)` parameters and returns follow the same type rules. Out parameters
  are non-const references; a `const&` struct parameter is an input.
- `BlueprintImplementableEvent` has no C++ body. `BlueprintNativeEvent` is implemented as
  `Foo_Implementation`, never `Foo`.
- Delegates: `DECLARE_DYNAMIC_MULTICAST_DELEGATE_OneParam(FOnHealthChanged, float, NewHealth);`
  sits **outside** the class, before it; the property is `UPROPERTY(BlueprintAssignable)`.
- `meta=(...)` keys are checked: `ClampMin`, `UIMin`, `EditCondition`, `AllowPrivateAccess`, ...
  A typo is a UHT warning, which `-WarningsAsErrors` (installed engines) makes an error.
- `UPROPERTY` inside `#if WITH_EDITOR` must be `#if WITH_EDITORONLY_DATA`.

## Modules and Build.cs

- Every `#include` of another module's header needs that module in the Build.cs:
  `PublicDependencyModuleNames` when **your public headers** include it, otherwise
  `PrivateDependencyModuleNames`. Prefer private: public dependencies leak into everyone who
  depends on you and slow their builds.
- Module names are case-sensitive on Linux and macOS. Copy them from `find_module`.
- Editor-only modules (`UnrealEd`, `Slate` editor widgets, `*Editor`) go under
  `if (Target.bBuildEditor)` in a runtime module, or in a separate `Editor` module listed in the
  `.uproject` with `"Type": "Editor"`. A Game target that links `UnrealEd` fails.
- A new module needs three things: a folder `Source/<Name>/` with `<Name>.Build.cs` whose class is
  named `<Name>`, an entry in the `.uproject` (or `.uplugin`) `Modules` list, and an
  `IMPLEMENT_MODULE(FDefaultModuleImpl, <Name>)` (or `IMPLEMENT_PRIMARY_GAME_MODULE` for the primary
  game module) in one `.cpp`. Then add it to the Target.cs `ExtraModuleNames` if a target must build
  it directly.
- Exporting across modules: a class used from another module is declared
  `class MYMODULE_API UMyThing`, where `MYMODULE` is the module name upper-cased. A missing
  `_API` is an LNK2019 unresolved external in the **other** module, not in yours.

## Includes (UE5, IWYU)

- Include what you use; do not rely on `CoreMinimal.h` pulling in engine headers. The path is
  relative to the module's `Public`/`Classes` folder: `#include "GameFramework/Actor.h"`, not
  `#include "Runtime/Engine/Classes/GameFramework/Actor.h"`.
- In headers, forward-declare (`class UStaticMeshComponent;`) and include in the `.cpp`.
- The `.cpp`'s first include is its own header.

## Objects and memory

- `UObject`s are created with `NewObject<UType>(Outer)`, actors with
  `GetWorld()->SpawnActor<AType>(...)`, components in a constructor with
  `CreateDefaultSubobject<UType>(TEXT("Name"))`. Never `new` a `UObject`.
- A `UObject*` held by a `UObject` is kept alive only if it is a `UPROPERTY` (or in an
  `FGCObject`'s referenced list). A raw member pointer to a `UObject` will dangle after a GC.
- Constructors run for the class default object too: no gameplay, no `GetWorld()` use, no
  spawning there. Do that in `BeginPlay`.
- `check()` crashes in every configuration; `ensure()` logs once and continues. Use `ensure` for
  recoverable problems.

## Reading a failed build

- `kind: "uht"` -- a reflection rule above. Fix the header; the compiler has not run yet.
- `kind: "rules"` -- a Build.cs or Target.cs problem: a module that does not exist, a plugin that
  is not installed. `module_dependencies` shows it with its line.
- `kind: "csharp"` -- the Build.cs or Target.cs itself does not compile (CS1002 is a missing `;`).
- `C2065` undeclared identifier: a missing `#include` or a missing module dependency.
- `C2039` is not a member: wrong type, or the declaration is in a header you did not include.
- `LNK2019`/`LNK2001` unresolved external: declared but not defined; or defined in a module you do
  not depend on; or the other module's class lacks its `_API` macro.
- `LNK1104` cannot open file: the DLL is locked by a running editor or game.
- One header error repeats for every file that includes it; `build_errors` folds those into one
  record with a `count`. Fix it once.
