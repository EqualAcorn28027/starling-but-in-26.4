package dev.horizonlab.parity;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.tree.ArgumentCommandNode;
import com.mojang.brigadier.tree.CommandNode;
import java.io.PrintWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.suggestions.CustomSuggestion;
import net.minecraft.commands.suggestions.SerializableCustomSuggestion;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;

/**
 * Lists the argument nodes of vanilla's full command tree (Commands with
 * CommandSelection.ALL, the tree the commands report shows) that carry a
 * custom suggestion provider, with the provider's network name: 26.4 sends
 * the serializable suggestion's command_suggestion_type registry key
 * (ClientboundCommandsPacket serializes `serializable()`; ask_server unless
 * it is one of the named client-side providers). One line per node: the path
 * of node names from the root, space separated, a tab, the provider id.
 */
public final class VanillaCommandSuggestionsExporter {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        CommandDispatcher<CommandSourceStack> dispatcher = new CommandDispatcher<>();
        Commands.registerVanillaCommands(
            dispatcher, Commands.CommandSelection.ALL,
            Commands.createValidationContext());
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            walk(dispatcher.getRoot(), "", out);
        }
    }

    static void walk(CommandNode<CommandSourceStack> node, String path, PrintWriter out) {
        for (CommandNode<CommandSourceStack> child : node.getChildren()) {
            String childPath = path.isEmpty() ? child.getName() : path + " " + child.getName();
            if (child instanceof ArgumentCommandNode<CommandSourceStack, ?> arg && arg.getCustomSuggestions() != null) {
                SerializableCustomSuggestion suggestion =
                    CustomSuggestion.unwrapOrThrow(arg.getCustomSuggestions()).serializable();
                out.println(childPath + "\t"
                    + BuiltInRegistries.COMMAND_SUGGESTION_TYPE.getKey(suggestion.type()));
            }
            walk(child, childPath, out);
        }
    }
}
